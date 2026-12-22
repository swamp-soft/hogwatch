//! Pure, deterministic process classification rules for `hogwatch`.
//!
//! Turns a [`ProcFacts`] snapshot into a [`Class`] (role, coarse tool kind, human-readable label,
//! group `app_name`, and optional agent/game metadata). Runs once per process lifetime; no OS calls,
//! clocks, environment reads, file I/O, randomness, or global mutable state.

use crate::types::{AgentKind, Class, ProcFacts, Role, ToolKind};

/// Maximum character length for [`Class::label`].
const MAX_LABEL_CHARS: usize = 48;

/// Classify a live process purely from its own observed [`ProcFacts`].
///
/// Precedence:
/// 1. [`Role::Launcher`] — OS/terminal plumbing whose children must not be charged to it.
/// 2. [`Role::System`] — core OS, kernel, driver, and security processes charged to Windows.
/// 3. [`Role::Agent`] — AI agent harnesses and local model servers (excluding Chromium/Electron
///    child subprocesses marked with `--type=...`, which remain [`Role::Plain`] so they roll up
///    into their parent agent group instead of creating duplicate agent groups).
/// 4. [`Role::Game`] — games launched from known game library roots or matching known game names.
/// 5. [`Role::Plain`] — user applications, shells, runtimes, compilers, watchers, and tools.
pub fn classify(f: &ProcFacts<'_>) -> Class {
    let stem = rule_stem(f);
    let args = parse_args(f);

    // Windows' own programs. Elsewhere another program can carry such a name, as a container
    // `registry` does.
    if f.windows && is_launcher(f.pid, stem, f.exe_path, f.system_root) {
        let label = launcher_label(stem, &args);
        let app_name = friendly_app_name(stem, f.exe_path)
            .map(str::to_string)
            .unwrap_or_else(|| stem.to_string());
        return Class {
            role: Role::Launcher,
            tool: ToolKind::Other,
            label: truncate_label(&label, MAX_LABEL_CHARS),
            app_name,
            agent_detail: None,
            game_title: None,
        };
    }

    if f.windows && is_system(stem, f.exe_path, f.system_root) {
        return Class {
            role: Role::System,
            tool: ToolKind::Other,
            label: truncate_label(stem, MAX_LABEL_CHARS),
            app_name: "Windows".to_string(),
            agent_detail: None,
            game_title: None,
        };
    }

    if let Some(class) = classify_agent(f, stem, &args) {
        return class;
    }

    if let Some(title) = detect_game(stem, f.exe_path) {
        return Class {
            role: Role::Game,
            tool: ToolKind::Other,
            label: truncate_label(&title, MAX_LABEL_CHARS),
            app_name: title.clone(),
            agent_detail: None,
            game_title: Some(title),
        };
    }

    let tool = classify_tool(stem, &args, f.cmdline);
    // A pass-through wrapper (`timeout 3600 ffmpeg …`) keeps its own role and tool kind, so
    // orphan, watcher and kill rules see the wrapper itself. Only its names follow the command.
    let (label, app_name) = match wrapped_names(stem, &args, f) {
        Some(w) => (
            truncate_label(&format!("{stem} · {}", w.label), MAX_LABEL_CHARS),
            w.app_name,
        ),
        None => {
            let label = truncate_label(&plain_label(stem, tool, &args, f.cmdline), MAX_LABEL_CHARS);
            let app_name = plain_app_name(stem, tool, &label, f.exe_path);
            (label, app_name)
        }
    };

    Class {
        role: Role::Plain,
        tool,
        label,
        app_name,
        agent_detail: None,
        game_title: None,
    }
}

// -------------------------------------------------------------------------------------------------
// Role: Launcher and System
// -------------------------------------------------------------------------------------------------

fn strip_win_prefix(path: &str) -> &str {
    path.strip_prefix(r"\\?\")
        .or_else(|| path.strip_prefix(r"\??\"))
        .unwrap_or(path)
}

fn system_drive_byte(system_root: Option<&str>) -> u8 {
    let root = strip_win_prefix(system_root.unwrap_or(r"C:\Windows"));
    let b = root.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        b[0].to_ascii_lowercase()
    } else {
        b'c'
    }
}

/// Check that `exe_path` starts with `<sys_drive>:` followed by `suffix` (ASCII case-insensitive,
/// `/` and `\` normalized).
fn starts_with_sys_drive_icase(exe_path: &str, system_root: Option<&str>, suffix: &str) -> bool {
    let p = strip_win_prefix(exe_path);
    let b = p.as_bytes();
    if b.len() < 2 || b[0].to_ascii_lowercase() != system_drive_byte(system_root) || b[1] != b':' {
        return false;
    }
    starts_with_path_icase(&p[2..], suffix)
}

fn starts_with_path_icase(exe_path: &str, prefix: &str) -> bool {
    let p = strip_win_prefix(exe_path);
    let b = p.as_bytes();
    let want = prefix.as_bytes();
    if b.len() < want.len() {
        return false;
    }
    b[..want.len()]
        .iter()
        .zip(want.iter())
        .all(|(&a, &c)| path_byte_eq_icase(a, c))
}

/// Return the relative tail inside `%SystemRoot%\` (or `\SystemRoot\`) if `exe_path` is strictly
/// rooted inside the actual OS Windows directory (never another drive like `D:\Windows\`).
fn tail_under_windows_root<'a>(exe_path: &'a str, system_root: Option<&str>) -> Option<&'a str> {
    let p = strip_win_prefix(exe_path);
    if starts_with_path_icase(p, r"\systemroot\") {
        return Some(&p[r"\systemroot\".len()..]);
    }
    let root = strip_win_prefix(system_root.unwrap_or(r"C:\Windows")).trim_end_matches(['\\', '/']);
    let pb = p.as_bytes();
    let rb = root.as_bytes();
    if pb.len() <= rb.len() {
        return None;
    }
    if !pb[..rb.len()]
        .iter()
        .zip(rb.iter())
        .all(|(&a, &c)| path_byte_eq_icase(a, c))
    {
        return None;
    }
    if pb[rb.len()] != b'\\' && pb[rb.len()] != b'/' {
        return None;
    }
    Some(&p[rb.len() + 1..])
}

/// Anchored check that `exe_path` resides directly inside the OS `%SystemRoot%\` (or `\SystemRoot\`)
/// and NOT inside any known user-writable Windows subfolder (`Temp`, `Tasks`, `tracing`,
/// `Registration\CRMLog`, `System32\Tasks`, `System32\spool\drivers\color`, etc.).
pub(crate) fn is_under_windows_root(exe_path: &str, system_root: Option<&str>) -> bool {
    let Some(rel) = tail_under_windows_root(exe_path, system_root) else {
        return false;
    };
    const WRITABLE_WINDOWS_SUBDIRS: &[&str] = &[
        r"temp\",
        r"tasks\",
        r"tracing\",
        r"registration\crmlog\",
        r"system32\tasks\",
        r"system32\spool\drivers\color\",
        r"system32\microsoft\crypto\rsa\machinekeys\",
        r"debug\wia\",
    ];
    !WRITABLE_WINDOWS_SUBDIRS
        .iter()
        .any(|sub| starts_with_path_icase(rel, sub))
}

pub(crate) fn is_trusted_system_path(exe_path: &str, system_root: Option<&str>) -> bool {
    is_under_windows_root(exe_path, system_root)
        || starts_with_sys_drive_icase(
            exe_path,
            system_root,
            r"\programdata\microsoft\windows defender\",
        )
        || starts_with_sys_drive_icase(exe_path, system_root, r"\program files\windows defender\")
        || starts_with_sys_drive_icase(
            exe_path,
            system_root,
            r"\program files\common files\microsoft shared\ink\",
        )
}

/// Anchored trusted install roots for Windows Terminal (`WindowsTerminal.exe`, `wt.exe`, `OpenConsole.exe`).
pub(crate) fn is_trusted_terminal_path(exe_path: &str, system_root: Option<&str>) -> bool {
    starts_with_sys_drive_icase(
        exe_path,
        system_root,
        r"\program files\windowsapps\microsoft.windowsterminal_",
    ) || starts_with_sys_drive_icase(exe_path, system_root, r"\program files\")
}

fn is_launcher(pid: u32, stem: &str, exe_path: Option<&str>, system_root: Option<&str>) -> bool {
    if pid == 0 && (stem.eq_ignore_ascii_case("system idle process") || stem == "unknown") {
        return true;
    }
    if stem.eq_ignore_ascii_case("system idle process") {
        return exe_path.is_none();
    }
    if matches_any_icase(stem, &["windowsterminal", "wt", "openconsole"]) {
        // Fail closed: launcher shielding requires a verified trusted install root. An
        // unreadable path never earns shielding — the sampler's SystemProcessIdInformation
        // fallback resolves genuine installs, so a still-unknown path is treated as untrusted.
        return exe_path.is_some_and(|p| is_trusted_terminal_path(p, system_root));
    }
    if matches_any_icase(
        stem,
        &[
            "explorer",
            "svchost",
            "services",
            "wininit",
            "winlogon",
            "conhost",
            "sihost",
            "runtimebroker",
            "userinit",
            "taskeng",
        ],
    ) {
        // Fail closed: require an exact OS SystemRoot path. Spoofed binaries
        // (e.g. `D:\Windows\svchost.exe`, `C:\Windows\Temp\svchost.exe`, `C:\Windows\Tasks\...`)
        // and processes whose path cannot be verified never receive launcher shielding.
        return exe_path.is_some_and(|p| is_under_windows_root(p, system_root));
    }
    false
}

fn launcher_label(stem: &str, args: &[String]) -> String {
    if stem.eq_ignore_ascii_case("svchost") {
        if let Some(svc) = find_flag_value(args, &["-s"]) {
            return format!("svchost · {svc}");
        }
        if let Some(grp) = find_flag_value(args, &["-k"]) {
            return format!("svchost · {grp}");
        }
    }
    stem.to_string()
}

fn is_system(stem: &str, exe_path: Option<&str>, system_root: Option<&str>) -> bool {
    if matches_any_icase(
        stem,
        &["system", "registry", "memory compression", "secure system"],
    ) {
        // Kernel pseudo-processes never have a user-readable executable path.
        return exe_path.is_none();
    }
    if matches_any_icase(
        stem,
        &[
            "smss",
            "csrss",
            "lsass",
            "lsaiso",
            "ngciso",
            "dwm",
            "audiodg",
            "fontdrvhost",
            "msmpeng",
            "mpdefendercoreservice",
            "nissrv",
            "defenderaiplatformhost",
            "defendersessionhelper",
            "securityhealthservice",
            "securityhealthhost",
            "securityhealthsystray",
            "wmiprvse",
            "searchindexer",
            "searchfilterhost",
            "searchprotocolhost",
            "wudfhost",
            "dashost",
            "spoolsv",
            "ctfmon",
            "aggregatorhost",
            "msdtc",
            "taskhostw",
            "dllhost",
            "backgroundtaskhost",
            "applicationframehost",
            "startmenuexperiencehost",
            "shellexperiencehost",
            "shellhost",
            "searchhost",
            "textinputhost",
            "tabtip",
            "smartscreen",
            "chxsmartscreen",
            "dataexchangehost",
            "prevhost",
            "useroobebroker",
        ],
    ) {
        // Fail closed: system shielding requires a verified trusted path. Kernel
        // pseudo-processes (System, Registry, Memory Compression, Secure System) are
        // handled above and never have a user-readable path; named binaries whose
        // path cannot be verified fall through to Role::Plain.
        return exe_path.is_some_and(|p| is_trusted_system_path(p, system_root));
    }
    false
}

// -------------------------------------------------------------------------------------------------
// Role: Agent
// -------------------------------------------------------------------------------------------------

fn classify_agent(f: &ProcFacts<'_>, stem: &str, args: &[String]) -> Option<Class> {
    let is_electron_child = chromium_subproc_label(args).is_some();

    // Claude Code CLI & Claude Desktop (`claude.exe` without `--type=...`).
    if stem.eq_ignore_ascii_case("claude") {
        if is_electron_child {
            return None;
        }
        let is_desktop = f.exe_path.is_some_and(|p| {
            contains_path_icase(p, r"\windowsapps\claude_")
                || contains_path_icase(p, r"\anthropicclaude\")
        });
        if is_desktop {
            return Some(make_agent(
                AgentKind::ClaudeCode,
                "claude",
                "Claude Desktop",
                Some("Desktop".to_string()),
            ));
        }
        let detail = parse_claude_detail(args);
        return Some(make_agent(
            AgentKind::ClaudeCode,
            "claude",
            "Claude Code",
            detail,
        ));
    }

    // Google Antigravity CLI (`agy.exe`) and desktop harness (`antigravity.exe`).
    if stem.eq_ignore_ascii_case("agy")
        || (stem.eq_ignore_ascii_case("antigravity") && !is_electron_child)
    {
        let detail = parse_agy_detail(args);
        return Some(make_agent(
            AgentKind::Antigravity,
            "agy",
            "Antigravity",
            detail,
        ));
    }

    // OpenAI Codex CLI & app-server daemon (`codex.exe`).
    if stem.eq_ignore_ascii_case("codex") {
        let detail = parse_codex_detail(args);
        return Some(make_agent(AgentKind::Codex, "codex", "Codex", detail));
    }

    // OpenAI Codex Desktop app ships as `ChatGPT.exe` inside `WindowsApps\OpenAI.Codex_*`.
    if stem.eq_ignore_ascii_case("chatgpt")
        && !is_electron_child
        && f.exe_path
            .is_some_and(|p| contains_path_icase(p, r"\openai.codex"))
    {
        return Some(make_agent(
            AgentKind::Codex,
            "codex",
            "Codex Desktop",
            Some("Desktop".to_string()),
        ));
    }

    // Mistral Vibe CLI, desktop app (`Vibe.exe`), and `vibe-app-server.exe`.
    if stem.eq_ignore_ascii_case("vibe-app-server") {
        return Some(make_agent(
            AgentKind::MistralVibe,
            "vibe",
            "Mistral Vibe",
            Some("app-server".to_string()),
        ));
    }
    if stem.eq_ignore_ascii_case("vibe") || stem.eq_ignore_ascii_case("mistral-vibe") {
        if is_electron_child {
            return None;
        }
        let is_desktop = f
            .exe_path
            .is_some_and(|p| contains_path_icase(p, r"\le-chat-desktop\"));
        let detail = if is_desktop {
            Some("Desktop".to_string())
        } else {
            parse_generic_cli_detail(args)
        };
        return Some(make_agent(
            AgentKind::MistralVibe,
            "vibe",
            "Mistral Vibe",
            detail,
        ));
    }

    // Google Gemini CLI (`gemini.exe`).
    if stem.eq_ignore_ascii_case("gemini") {
        let detail = parse_generic_cli_detail(args);
        return Some(make_agent(
            AgentKind::GeminiCli,
            "gemini",
            "Gemini CLI",
            detail,
        ));
    }

    // Cursor Agent (`cursor-agent.exe` or `cursor.exe agent`).
    if stem.eq_ignore_ascii_case("cursor-agent") || stem.eq_ignore_ascii_case("cursor-agent-cli") {
        let detail = parse_generic_cli_detail(args);
        return Some(make_agent(
            AgentKind::Cursor,
            "cursor-agent",
            "Cursor Agent",
            detail,
        ));
    }
    if stem.eq_ignore_ascii_case("cursor") && !is_electron_child && has_cursor_agent_flag(args) {
        let detail = parse_generic_cli_detail(args);
        return Some(make_agent(
            AgentKind::Cursor,
            "cursor-agent",
            "Cursor Agent",
            detail,
        ));
    }

    // Local model servers.
    if stem.eq_ignore_ascii_case("ollama")
        || stem.eq_ignore_ascii_case("ollama app")
        || stem.eq_ignore_ascii_case("ollama_llama_server")
    {
        let detail = parse_ollama_detail(stem, args);
        return Some(make_agent(
            AgentKind::LocalModel,
            "ollama",
            "Ollama",
            detail,
        ));
    }
    if stem.eq_ignore_ascii_case("llama-server") || stem.eq_ignore_ascii_case("llama-cli") {
        let detail = find_flag_value(args, &["-m", "--model"]).map(|m| basename(m).to_string());
        return Some(make_agent(AgentKind::LocalModel, stem, "llama.cpp", detail));
    }
    if (stem.eq_ignore_ascii_case("lm studio") && !is_electron_child)
        || stem.eq_ignore_ascii_case("lms")
    {
        let detail = first_subcommand(args, &[]).map(str::to_string);
        return Some(make_agent(
            AgentKind::LocalModel,
            "lm-studio",
            "LM Studio",
            detail,
        ));
    }
    if matches_any_icase(stem, &["vllm", "koboldcpp", "tabby"]) {
        return Some(make_agent(AgentKind::LocalModel, stem, stem, None));
    }

    // Other standalone AI CLIs.
    if let Some(app_name) = other_ai_app_name(stem) {
        let detail = parse_generic_cli_detail(args);
        return Some(make_agent(AgentKind::OtherAi, stem, app_name, detail));
    }

    // Node-hosted AI CLIs (`node.exe` running claude-code, gemini-cli, codex, opencode, kimi).
    if stem.eq_ignore_ascii_case("node") {
        return classify_node_agent(args);
    }

    // Python-hosted AI agents and local model workers.
    if matches_any_icase(stem, &["python", "python3", "pythonw", "py"]) {
        return classify_python_agent(args);
    }

    None
}

fn make_agent(
    kind: AgentKind,
    short_name: &str,
    app_name: &str,
    agent_detail: Option<String>,
) -> Class {
    let label = match &agent_detail {
        Some(d) if !d.is_empty() => format!("{short_name} · {d}"),
        _ => short_name.to_string(),
    };
    Class {
        role: Role::Agent(kind),
        tool: ToolKind::Other,
        label: truncate_label(&label, MAX_LABEL_CHARS),
        app_name: app_name.to_string(),
        agent_detail,
        game_title: None,
    }
}

fn other_ai_app_name(stem: &str) -> Option<&'static str> {
    if stem.eq_ignore_ascii_case("aider") {
        Some("Aider")
    } else if stem.eq_ignore_ascii_case("opencode") {
        Some("OpenCode")
    } else if stem.eq_ignore_ascii_case("goose") {
        Some("Goose")
    } else if stem.eq_ignore_ascii_case("kimi") {
        Some("Kimi")
    } else if stem.eq_ignore_ascii_case("cline") {
        Some("Cline")
    } else {
        None
    }
}

fn has_cursor_agent_flag(args: &[String]) -> bool {
    args.iter()
        .any(|a| a.eq_ignore_ascii_case("agent") || a.eq_ignore_ascii_case("--agent"))
}

fn classify_node_agent(args: &[String]) -> Option<Class> {
    let (script_idx, script) = find_node_script(args)?;
    let rest = &args[script_idx + 1..];

    if contains_path_icase(script, "@anthropic-ai/claude-code")
        || has_path_segment_icase(script, "claude-code")
    {
        let detail = parse_claude_detail(rest);
        return Some(make_agent(
            AgentKind::ClaudeCode,
            "claude",
            "Claude Code",
            detail,
        ));
    }

    if contains_path_icase(script, "@google/gemini-cli")
        || has_path_segment_icase(script, "gemini-cli")
    {
        let detail = parse_generic_cli_detail(rest);
        return Some(make_agent(
            AgentKind::GeminiCli,
            "gemini",
            "Gemini CLI",
            detail,
        ));
    }

    if contains_path_icase(script, "@openai/codex") {
        let detail = parse_codex_detail(rest).or_else(|| Some("cli".to_string()));
        return Some(make_agent(AgentKind::Codex, "codex", "Codex", detail));
    }

    if has_path_segment_icase(script, "opencode") || contains_path_icase(script, "@opencode") {
        let detail = parse_generic_cli_detail(rest);
        return Some(make_agent(
            AgentKind::OtherAi,
            "opencode",
            "OpenCode",
            detail,
        ));
    }

    if has_path_segment_icase(script, "kimi-cli") {
        let detail = parse_generic_cli_detail(rest);
        return Some(make_agent(AgentKind::OtherAi, "kimi", "Kimi", detail));
    }

    None
}

fn classify_python_agent(args: &[String]) -> Option<Class> {
    if let Some(module) = find_python_module(args) {
        if module.eq_ignore_ascii_case("localai_workers")
            || module.eq_ignore_ascii_case("vllm")
            || contains_ascii_icase(module, "llama_cpp.server")
            || module.eq_ignore_ascii_case("sglang")
        {
            let app_name = if module.eq_ignore_ascii_case("localai_workers") {
                "LocalAI"
            } else {
                module
            };
            return Some(make_agent(
                AgentKind::LocalModel,
                "python",
                app_name,
                Some(module.to_string()),
            ));
        }
        if module.eq_ignore_ascii_case("mistral_vibe") || module.eq_ignore_ascii_case("vibe") {
            return Some(make_agent(
                AgentKind::MistralVibe,
                "vibe",
                "Mistral Vibe",
                parse_generic_cli_detail(args),
            ));
        }
        if module.eq_ignore_ascii_case("aider") {
            return Some(make_agent(
                AgentKind::OtherAi,
                "aider",
                "Aider",
                parse_generic_cli_detail(args),
            ));
        }
    }

    if let Some(script) = find_python_script(args) {
        let base = strip_exe_suffix(basename(script));
        if base.eq_ignore_ascii_case("aider") {
            return Some(make_agent(
                AgentKind::OtherAi,
                "aider",
                "Aider",
                parse_generic_cli_detail(args),
            ));
        }
        if base.eq_ignore_ascii_case("mistral-vibe") || base.eq_ignore_ascii_case("vibe") {
            return Some(make_agent(
                AgentKind::MistralVibe,
                "vibe",
                "Mistral Vibe",
                parse_generic_cli_detail(args),
            ));
        }
    }

    None
}

fn parse_agy_detail(args: &[String]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut headless = false;
    let mut conv: Option<String> = None;
    let mut model: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if let Some(val) = strip_flag_eq_icase(a, "--conversation=") {
            if !val.is_empty() && conv.is_none() {
                conv = Some(format!("conv {}", first_n_chars(val, 8)));
            }
        } else if a.eq_ignore_ascii_case("--conversation") {
            if let Some(val) = args.get(i + 1)
                && !val.starts_with('-')
                && !val.is_empty()
            {
                if conv.is_none() {
                    conv = Some(format!("conv {}", first_n_chars(val, 8)));
                }
                i += 1;
            }
        } else if let Some(val) =
            strip_flag_eq_icase(a, "--resume=").or_else(|| strip_flag_eq_icase(a, "-r="))
        {
            if conv.is_none() {
                conv = Some(if val.is_empty() {
                    "resume".to_string()
                } else {
                    format!("conv {}", first_n_chars(val, 8))
                });
            }
        } else if a.eq_ignore_ascii_case("--resume") || a == "-r" {
            if let Some(val) = args.get(i + 1)
                && !val.starts_with('-')
                && !val.is_empty()
            {
                if conv.is_none() {
                    conv = Some(format!("conv {}", first_n_chars(val, 8)));
                }
                i += 1;
            } else if conv.is_none() {
                conv = Some("resume".to_string());
            }
        } else if a == "-p"
            || a.eq_ignore_ascii_case("--print")
            || a.eq_ignore_ascii_case("--prompt")
            || strip_flag_eq_icase(a, "--prompt=").is_some()
            || strip_flag_eq_icase(a, "--print=").is_some()
        {
            headless = true;
        } else if let Some(val) = strip_flag_eq_icase(a, "--model=") {
            if !val.is_empty() && model.is_none() {
                model = Some(format!("model {val}"));
            }
        } else if (a.eq_ignore_ascii_case("--model") || a == "-m")
            && let Some(val) = args.get(i + 1)
            && !val.starts_with('-')
            && !val.is_empty()
        {
            if model.is_none() {
                model = Some(format!("model {val}"));
            }
            i += 1;
        }
        i += 1;
    }

    if let Some(c) = conv {
        parts.push(c);
    }
    if headless {
        parts.push("headless".to_string());
    }
    if let Some(m) = model {
        parts.push(m);
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn parse_claude_detail(args: &[String]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut headless = false;
    let mut resume: Option<String> = None;
    let mut cont = false;
    let mut model: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if let Some(val) =
            strip_flag_eq_icase(a, "--resume=").or_else(|| strip_flag_eq_icase(a, "-r="))
        {
            if resume.is_none() {
                resume = Some(if val.is_empty() {
                    "resume".to_string()
                } else {
                    format!("resume {}", first_n_chars(val, 8))
                });
            }
        } else if a.eq_ignore_ascii_case("--resume") || a == "-r" {
            if let Some(val) = args.get(i + 1)
                && !val.starts_with('-')
                && !val.is_empty()
            {
                if resume.is_none() {
                    resume = Some(format!("resume {}", first_n_chars(val, 8)));
                }
                i += 1;
            } else if resume.is_none() {
                resume = Some("resume".to_string());
            }
        } else if a.eq_ignore_ascii_case("--continue") || a == "-c" {
            cont = true;
        } else if a == "-p" || a.eq_ignore_ascii_case("--print") {
            headless = true;
        } else if let Some(val) = strip_flag_eq_icase(a, "--model=") {
            if !val.is_empty() && model.is_none() {
                model = Some(format!("model {val}"));
            }
        } else if a.eq_ignore_ascii_case("--model")
            && let Some(val) = args.get(i + 1)
            && !val.starts_with('-')
            && !val.is_empty()
        {
            if model.is_none() {
                model = Some(format!("model {val}"));
            }
            i += 1;
        }
        i += 1;
    }

    if let Some(r) = resume {
        parts.push(r);
    } else if cont {
        parts.push("continue".to_string());
    }
    if headless {
        parts.push("headless".to_string());
    }
    if let Some(m) = model {
        parts.push(m);
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn parse_codex_detail(args: &[String]) -> Option<String> {
    const VALUE_FLAGS: &[&str] = &[
        "-c",
        "--config",
        "-m",
        "--model",
        "-p",
        "--profile",
        "-C",
        "--cd",
        "-a",
        "--ask-for-approval",
        "-s",
        "--sandbox",
        "-i",
        "--image",
    ];

    let subcmd = first_subcommand(args, VALUE_FLAGS);
    let model = find_flag_value(args, &["-m", "--model"]);

    if let Some(cmd) = subcmd {
        if cmd.eq_ignore_ascii_case("app-server") {
            return Some("app-server daemon".to_string());
        }
        return match model {
            Some(m) => Some(format!("{cmd}, model {m}")),
            None => Some(cmd.to_string()),
        };
    }

    model.map(|m| format!("model {m}"))
}

fn parse_generic_cli_detail(args: &[String]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut headless = false;
    let mut model: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-p"
            || a.eq_ignore_ascii_case("--print")
            || a.eq_ignore_ascii_case("--prompt")
            || strip_flag_eq_icase(a, "--prompt=").is_some()
        {
            headless = true;
        } else if let Some(val) = strip_flag_eq_icase(a, "--model=") {
            if !val.is_empty() && model.is_none() {
                model = Some(format!("model {val}"));
            }
        } else if (a.eq_ignore_ascii_case("--model") || a == "-m")
            && let Some(val) = args.get(i + 1)
            && !val.starts_with('-')
            && !val.is_empty()
        {
            if model.is_none() {
                model = Some(format!("model {val}"));
            }
            i += 1;
        }
        i += 1;
    }

    if headless {
        parts.push("headless".to_string());
    }
    if let Some(m) = model {
        parts.push(m);
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn parse_ollama_detail(stem: &str, args: &[String]) -> Option<String> {
    if stem.eq_ignore_ascii_case("ollama_llama_server") {
        return Some("runner".to_string());
    }
    let sub = first_subcommand(args, &[])?;
    if sub.eq_ignore_ascii_case("run") {
        // Grab the model argument right after `run`.
        let mut seen_run = false;
        for a in args {
            if !seen_run {
                if a.eq_ignore_ascii_case("run") {
                    seen_run = true;
                }
                continue;
            }
            if !a.starts_with('-') && !a.is_empty() {
                return Some(format!("run {a}"));
            }
        }
    }
    Some(sub.to_string())
}

// -------------------------------------------------------------------------------------------------
// Role: Game
// -------------------------------------------------------------------------------------------------

fn detect_game(stem: &str, exe_path: Option<&str>) -> Option<String> {
    // Store clients, overlays, and crash reporters live adjacent to or inside game roots;
    // never classify them as games.
    if matches_any_icase(
        stem,
        &[
            "steam",
            "steamwebhelper",
            "steamservice",
            "gameoverlayui",
            "steamerrorreporter",
            "epicgameslauncher",
            "epicwebhelper",
            "riotclientservices",
            "riotclientux",
            "riotclientuxrender",
            "galaxyclient",
            "eadesktop",
            "ubisoftconnect",
            "battle.net",
            "crashpad_handler",
            "crashreporter",
        ],
    ) {
        return None;
    }

    if let Some(path) = exe_path {
        let roots: &[(&str, &[&str])] = &[
            (r"\steamapps\common\", &["steamworks shared", "steamvr"]),
            (r"\epic games\", &["launcher", "directxredist"]),
            (r"\gog galaxy\games\", &[]),
            (r"\xboxgames\", &[]),
            (r"\riot games\", &["riot client"]),
        ];

        for (marker, excluded) in roots {
            if let Some(folder) = extract_folder_after_marker(path, marker)
                && !matches_any_icase(&folder, excluded)
            {
                return Some(folder);
            }
        }
    }

    known_game_name(stem).map(str::to_string)
}

fn known_game_name(stem: &str) -> Option<&'static str> {
    if stem.eq_ignore_ascii_case("nuclearoption") {
        Some("Nuclear Option")
    } else if stem.eq_ignore_ascii_case("dcs") {
        Some("DCS World")
    } else if stem.eq_ignore_ascii_case("flightsimulator") {
        Some("Microsoft Flight Simulator")
    } else if stem.eq_ignore_ascii_case("flightsimulator2024") {
        Some("Microsoft Flight Simulator 2024")
    } else if stem.eq_ignore_ascii_case("cs2") {
        Some("Counter-Strike 2")
    } else if stem.eq_ignore_ascii_case("valorant-win64-shipping") {
        Some("VALORANT")
    } else if stem.eq_ignore_ascii_case("eldenring") {
        Some("ELDEN RING")
    } else if stem.eq_ignore_ascii_case("cyberpunk2077") {
        Some("Cyberpunk 2077")
    } else if stem.eq_ignore_ascii_case("bg3") || stem.eq_ignore_ascii_case("bg3_dx11") {
        Some("Baldur's Gate 3")
    } else if stem.eq_ignore_ascii_case("factorio") {
        Some("Factorio")
    } else if stem.eq_ignore_ascii_case("helldivers2") {
        Some("HELLDIVERS 2")
    } else if stem.eq_ignore_ascii_case("warthunder") || stem.eq_ignore_ascii_case("aces") {
        Some("War Thunder")
    } else if stem.eq_ignore_ascii_case("ksp_x64") || stem.eq_ignore_ascii_case("ksp2_x64") {
        Some("Kerbal Space Program")
    } else {
        None
    }
}

// -------------------------------------------------------------------------------------------------
// Role: Plain — ToolKind, label, and app_name
// -------------------------------------------------------------------------------------------------

fn classify_tool(stem: &str, args: &[String], cmdline: Option<&str>) -> ToolKind {
    // Watchers first because `pwsh -Command "Get-Content ... -Wait"` is a Watcher, not a Shell.
    // `tail` without `-f`/`-F`/`--follow` falls into `Search` alongside `head`.
    if stem.eq_ignore_ascii_case("tail") {
        if cmdline.is_none() || tail_follow_flag(args).is_some() {
            return ToolKind::Watcher;
        }
        return ToolKind::Search;
    }
    if (stem.eq_ignore_ascii_case("pwsh") || stem.eq_ignore_ascii_case("powershell"))
        && is_pwsh_wait_watcher(cmdline)
    {
        return ToolKind::Watcher;
    }
    // Periodic command pollers & file watchers (`watch` belongs here because it loops indefinitely).
    if matches_any_icase(
        stem,
        &[
            "watch",
            "watchexec",
            "entr",
            "fswatch",
            "chokidar",
            "cargo-watch",
            "nodemon",
        ],
    ) {
        return ToolKind::Watcher;
    }

    // Shells and shell flow-control/timing helpers (`sleep`, `timeout`).
    // `sleep` and `timeout` live in `Shell` rather than `Watcher` so several live short sleeps
    // never trip `LeakedWatcher`'s 3-copy duplicate threshold, while orphaned ones are caught by
    // `Orphan`. Terminal GUI wrappers (`mintty`, `git-bash`) and `wslhost` stay `Other` so they
    // are not falsely flagged as orphans when their launcher exits.
    if matches_any_icase(
        stem,
        &[
            "pwsh",
            "powershell",
            "cmd",
            "bash",
            "sh",
            "zsh",
            "fish",
            "nu",
            "dash",
            "ash",
            "wsl",
            "sleep",
            "timeout",
        ],
    ) {
        return ToolKind::Shell;
    }

    // `dotnet` and `go` split between Build and Runtime depending on subcommand.
    if stem.eq_ignore_ascii_case("dotnet") {
        let sub = first_subcommand(args, &[]);
        return if sub.is_some_and(|s| {
            matches_any_icase(
                s,
                &[
                    "build", "publish", "pack", "test", "restore", "clean", "msbuild",
                ],
            )
        }) {
            ToolKind::Build
        } else {
            ToolKind::Runtime
        };
    }
    if stem.eq_ignore_ascii_case("go") {
        let sub = first_subcommand(args, &[]);
        return if sub.is_some_and(|s| s.eq_ignore_ascii_case("run")) {
            ToolKind::Runtime
        } else {
            ToolKind::Build
        };
    }

    // Compilers / build drivers.
    if matches_any_icase(
        stem,
        &[
            "cargo",
            "rustc",
            "rustdoc",
            "clippy-driver",
            "link",
            "lld",
            "lld-link",
            "rust-lld",
            "cl",
            "msbuild",
            "cmake",
            "ninja",
            "make",
            "mingw32-make",
            "nmake",
            "clang",
            "clang++",
            "gcc",
            "g++",
            "cc1",
            "cc1plus",
            "ld",
            "ar",
            "csc",
            "vbc",
            "vbcscompiler",
            "bazel",
            "gradle",
            "mvn",
            "tsc",
            "esbuild",
            "swc",
            "vite",
            "webpack",
            "sccache",
            "ccache",
            "maturin",
        ],
    ) {
        return ToolKind::Build;
    }

    // Language runtimes / interpreters.
    if matches_any_icase(
        stem,
        &[
            "node",
            "node_repl",
            "python",
            "python3",
            "pythonw",
            "py",
            "uv",
            "uvx",
            "deno",
            "bun",
            "java",
            "javaw",
            "ruby",
            "perl",
            "php",
            "lua",
            "luajit",
            "julia",
            "rscript",
            "erl",
            "beam.smp",
            "npm",
            "npx",
            "pnpm",
            "yarn",
            "pip",
            "pip3",
        ],
    ) {
        return ToolKind::Runtime;
    }

    // Search, file-inspection, and POSIX text-stream pipeline utilities (`grep`/`sed`/`awk`/`cut`/
    // `sort`/`uniq`/`wc`/`tr`/`head`/`cat`/`tee`/`xargs`, plus pagers `less`/`more`). Grouped under
    // `Search` so orphaned pipeline stages left behind by dead shells are caught by `Orphan`.
    // GUI search apps (e.g. Voidtools `Everything.exe`) deliberately remain `Other`.
    if matches_any_icase(
        stem,
        &[
            "rg", "fd", "grep", "egrep", "fgrep", "ag", "ack", "find", "findstr", "fzf", "bat",
            "jq", "yq", "awk", "gawk", "sed", "cut", "sort", "uniq", "wc", "tr", "head", "cat",
            "tee", "xargs", "less", "more",
        ],
    ) {
        return ToolKind::Search;
    }

    // Version control.
    if matches_any_icase(
        stem,
        &[
            "git",
            "git-remote-https",
            "git-remote-http",
            "git-upload-pack",
            "git-receive-pack",
            "git-lfs",
            "jj",
            "gh",
            "glab",
            "lazygit",
            "delta",
            "hg",
            "svn",
            "p4",
        ],
    ) {
        return ToolKind::Vcs;
    }

    // Network / transfer / standalone CLI HTTP servers.
    // Persistent daemons (`sshd`, `ssh-agent`, `tailscaled`) remain `Other` so detached agents or
    // services are never falsely flagged as orphaned CLI transfers.
    if matches_any_icase(
        stem,
        &[
            "curl",
            "wget",
            "ssh",
            "scp",
            "sftp",
            "rclone",
            "aws",
            "az",
            "gcloud",
            "kubectl",
            "docker",
            "tailscale",
            "cloudflared",
            "ngrok",
            "nc",
            "ncat",
            "socat",
            "caddy",
            "nginx",
            "httpd",
            "miniserve",
            "http-server",
            "xh",
        ],
    ) {
        return ToolKind::Network;
    }

    // Heavy content creation tools.
    if matches_any_icase(
        stem,
        &[
            "blender",
            "unity",
            "unityhub",
            "unrealeditor",
            "unrealeditor-win64-shipping",
            "ue4editor",
            "ffmpeg",
            "ffprobe",
            "tesseract",
            "magick",
            "krita",
            "inkscape",
            "photoshop",
            "afterfx",
            "premiere",
            "resolve",
            "obs64",
            "obs32",
            "handbrake",
            "handbrakecli",
            "audacity",
            "houdini",
            "maya",
            "3dsmax",
        ],
    ) || starts_with_icase(stem, "gimp")
        || starts_with_icase(stem, "godot")
        || starts_with_icase(stem, "substance")
    {
        return ToolKind::Content;
    }

    // Backup / sync.
    if matches_any_icase(
        stem,
        &[
            "restic",
            "robocopy",
            "rsync",
            "onedrive",
            "onedrive.sync.service",
            "onedrivestandaloneupdater",
            "kopia",
            "borg",
            "duplicati",
            "syncthing",
            "dropbox",
            "googledrivefs",
            "backblaze",
            "bztransmit",
            "bztransmit64",
            "vssadmin",
            "wbadmin",
        ],
    ) {
        return ToolKind::Backup;
    }

    // Web browsers & embedded Chromium webviews.
    if matches_any_icase(
        stem,
        &[
            "firefox",
            "chrome",
            "msedge",
            "msedgewebview2",
            "brave",
            "opera",
            "vivaldi",
            "waterfox",
            "librewolf",
            "zen",
            "arc",
            "chromium",
            "thorium",
            "floorp",
            "iexplore",
            "steamwebhelper",
        ],
    ) {
        return ToolKind::Browser;
    }

    // Editors / IDEs / language servers.
    if matches_any_icase(
        stem,
        &[
            "code",
            "code - insiders",
            "cursor",
            "windsurf",
            "nvim",
            "vim",
            "gvim",
            "devenv",
            "rider64",
            "idea64",
            "pycharm64",
            "clion64",
            "goland64",
            "webstorm64",
            "rustrover64",
            "zed",
            "sublime_text",
            "notepad++",
            "notepad",
            "emacs",
            "hx",
            "helix",
            "rust-analyzer",
        ],
    ) {
        return ToolKind::Editor;
    }

    ToolKind::Other
}

/// How many nested pass-through wrappers are followed (`timeout 60 nice env python …`).
const MAX_WRAPPER_DEPTH: usize = 4;

/// The label and group name of the command a pass-through wrapper runs.
struct WrappedNames {
    label: String,
    app_name: String,
}

/// Names for a wrapper process, taken from the command it runs, as that command would be named if
/// it had been started directly. `None` when `stem` isn't a wrapper or its arguments don't parse.
///
/// Windows ships its own `timeout.exe` (a pause: `timeout /t 10`) and `sudo.exe`. Executables under
/// `%SystemRoot%` are never read as wrappers.
fn wrapped_names(stem: &str, args: &[String], f: &ProcFacts<'_>) -> Option<WrappedNames> {
    if !crate::wrappers::is_wrapper(stem) {
        return None;
    }
    let system_root = f.system_root;
    if f.exe_path
        .is_some_and(|p| tail_under_windows_root(p, system_root).is_some())
    {
        return None;
    }
    let args = own_arguments(stem, args, f)?;
    let mut argv = crate::wrappers::wrapped_argv(stem, args)?;
    for _ in 1..MAX_WRAPPER_DEPTH {
        let program = argv.first()?;
        // `env FOO=1 C:\Windows\System32\timeout.exe 5` runs Windows' pause, not a wrapper.
        if tail_under_windows_root(program, system_root).is_some() {
            break;
        }
        let inner = command_stem(program)?;
        match crate::wrappers::wrapped_argv(inner, &argv[1..]) {
            Some(next) => argv = next,
            None => break,
        }
    }
    let (program, rest) = argv.split_first()?;
    let command = command_stem(program)?;
    let cmdline = join_cmdline(argv.iter().map(String::as_str));
    let tool = classify_tool(command, rest, Some(&cmdline));
    let label = truncate_label(
        &plain_label(command, tool, rest, Some(&cmdline)),
        MAX_LABEL_CHARS,
    );
    // A program given by path can match the path-disambiguated friendly names.
    let path = program.contains(['/', '\\']).then_some(program.as_str());
    let app_name = plain_app_name(command, tool, &label, path);
    Some(WrappedNames { label, app_name })
}

/// Shells that run wrapper scripts by `#!` line.
const SCRIPT_SHELLS: &[&str] = &["sh", "bash", "dash", "ash", "zsh", "ksh"];

/// The wrapper's own arguments.
///
/// A wrapper that is a shell script (Debian's `xvfb-run` is `#!/bin/sh`) is reported on Linux with
/// the script's name, the shell's executable and a command line that starts with the interpreter:
/// `/bin/sh /usr/bin/xvfb-run -a pytest`, or `/bin/sh -e /usr/bin/xvfb-run …` when the `#!` line
/// passes a flag. When the command line starts with the executable's own path, [`parse_args`] has
/// already dropped the interpreter. Either way the wrapper's own arguments follow the script.
///
/// A wrapper binary's executable is the wrapper and its command line starts with its own name, so
/// `sudo sh -c …` is never read this way, even when another user's executable can't be read.
/// `None` when the command line starts with a shell but the wrapper's script doesn't follow it.
fn own_arguments<'a>(stem: &str, args: &'a [String], f: &ProcFacts<'_>) -> Option<&'a [String]> {
    let is_shell =
        |program: &str| command_stem(program).is_some_and(|s| matches_any_icase(s, SCRIPT_SHELLS));
    if f.exe_path
        .and_then(command_stem)
        .is_some_and(|e| e.eq_ignore_ascii_case(stem))
    {
        return Some(args);
    }
    let argv0 = f.cmdline.and_then(|c| split_cmdline(c).into_iter().next());
    if !argv0.as_deref().is_some_and(is_shell) {
        return Some(args);
    }
    let mut rest = match args.split_first() {
        Some((first, rest)) if is_shell(first) => rest,
        _ => args,
    };
    // `#!/bin/sh -e` passes flags, and `-` or `--` ends them. `-c` and `-s` run commands from a
    // string or from stdin, not from the script.
    while let Some((flag, more)) = rest.split_first() {
        if !flag.starts_with('-') {
            break;
        }
        if !flag.starts_with("--") && flag.contains(['c', 's']) {
            return None;
        }
        rest = more;
        if flag == "-" || flag == "--" {
            break;
        }
    }
    match rest.split_first() {
        Some((script, after))
            if command_stem(script).is_some_and(|s| s.eq_ignore_ascii_case(stem)) =>
        {
            Some(after)
        }
        _ => None,
    }
}

/// The image stem of a program named on a command line: `D:/sim/solver.exe` → `solver`.
fn command_stem(program: &str) -> Option<&str> {
    let stem = strip_exe_suffix(basename(program));
    (!stem.is_empty()).then_some(stem)
}

fn plain_label(stem: &str, tool: ToolKind, args: &[String], cmdline: Option<&str>) -> String {
    if stem.eq_ignore_ascii_case("pwsh") || stem.eq_ignore_ascii_case("powershell") {
        return pwsh_label(stem, args);
    }
    if stem.eq_ignore_ascii_case("cmd") {
        return cmd_label(cmdline, args);
    }
    if matches_any_icase(stem, &["bash", "sh", "zsh", "fish", "nu", "dash", "ash"]) {
        return posix_shell_label(stem, args);
    }
    if matches_any_icase(stem, &["python", "python3", "pythonw", "py"]) {
        return python_label(stem, args);
    }
    if stem.eq_ignore_ascii_case("node") {
        return node_label(args);
    }
    if stem.eq_ignore_ascii_case("deno") || stem.eq_ignore_ascii_case("bun") {
        return deno_bun_label(stem, args);
    }
    if stem.eq_ignore_ascii_case("uv") {
        return uv_label(args);
    }
    if stem.eq_ignore_ascii_case("uvx") {
        return uvx_label(args);
    }
    if stem.eq_ignore_ascii_case("tail") {
        return tail_label(args);
    }
    if stem.eq_ignore_ascii_case("cargo") {
        return cargo_label(args);
    }
    if stem.eq_ignore_ascii_case("git") {
        return git_label(args);
    }
    if stem.eq_ignore_ascii_case("dotnet") {
        return dotnet_label(args);
    }
    if stem.eq_ignore_ascii_case("java") || stem.eq_ignore_ascii_case("javaw") {
        return java_label(stem, args);
    }
    if matches_any_icase(
        stem,
        &["go", "jj", "gh", "docker", "kubectl", "aws", "rclone"],
    ) {
        if let Some(sub) = first_subcommand(args, &[]) {
            return format!("{stem} {sub}");
        }
        return stem.to_string();
    }

    // Firefox content processes.
    if stem.eq_ignore_ascii_case("firefox") {
        if args.iter().any(|a| a.eq_ignore_ascii_case("-contentproc")) {
            return "firefox · content".to_string();
        }
        return "firefox".to_string();
    }

    // Edge WebView2: prefer host app name when available.
    if stem.eq_ignore_ascii_case("msedgewebview2")
        && let Some(host) = find_flag_value(args, &["--webview-exe-name"])
    {
        let host_stem = strip_exe_suffix(basename(host));
        let host_short = host_stem.strip_suffix(".Root").unwrap_or(host_stem);
        if !host_short.is_empty() {
            return match chromium_subproc_label(args) {
                Some(sub) => format!("webview · {host_short} ({sub})"),
                None => format!("webview · {host_short}"),
            };
        }
    }

    // Chromium / Electron subprocesses (`--type=renderer`, `--type=gpu-process`, etc.).
    if let Some(sub) = chromium_subproc_label(args) {
        let display_stem = if stem.eq_ignore_ascii_case("chatgpt")
            && cmdline.is_some_and(|c| contains_path_icase(c, "openai.codex"))
        {
            "codex"
        } else if stem.eq_ignore_ascii_case("vibe") {
            "vibe"
        } else if stem.eq_ignore_ascii_case("claude") {
            "claude"
        } else {
            stem
        };
        return format!("{display_stem} · {sub}");
    }

    let _ = tool;
    stem.to_string()
}

fn plain_app_name(stem: &str, tool: ToolKind, label: &str, exe_path: Option<&str>) -> String {
    // Shells, runtimes, and watchers use their specific label as app_name so two unrelated
    // scheduled scripts or log tails never merge into one group.
    if matches!(
        tool,
        ToolKind::Shell | ToolKind::Runtime | ToolKind::Watcher
    ) {
        return label.to_string();
    }
    if let Some(friendly) = friendly_app_name(stem, exe_path) {
        return friendly.to_string();
    }
    stem.to_string()
}

fn friendly_app_name(stem: &str, exe_path: Option<&str>) -> Option<&'static str> {
    // Path-disambiguated helper executables.
    if stem.eq_ignore_ascii_case("crashhelper")
        && exe_path.is_some_and(|p| contains_path_icase(p, r"\mozilla firefox\"))
    {
        return Some("Firefox");
    }
    if stem.eq_ignore_ascii_case("crashpad_handler")
        && exe_path.is_some_and(|p| contains_ascii_icase(p, "spotify"))
    {
        return Some("Spotify");
    }
    if stem.eq_ignore_ascii_case("chatgpt")
        && exe_path.is_some_and(|p| contains_path_icase(p, r"\openai.codex"))
    {
        return Some("Codex Desktop");
    }
    if stem.eq_ignore_ascii_case("claude") {
        if exe_path.is_some_and(|p| {
            contains_path_icase(p, r"\windowsapps\claude_")
                || contains_path_icase(p, r"\anthropicclaude\")
        }) {
            return Some("Claude Desktop");
        }
        return Some("Claude Code");
    }
    if stem.eq_ignore_ascii_case("key-server")
        && exe_path.is_some_and(|p| contains_path_icase(p, r"\le-chat-desktop\"))
    {
        return Some("Mistral Vibe");
    }

    // Browsers.
    if stem.eq_ignore_ascii_case("firefox") {
        return Some("Firefox");
    }
    if stem.eq_ignore_ascii_case("chrome") {
        return Some("Chrome");
    }
    if stem.eq_ignore_ascii_case("msedge") {
        return Some("Edge");
    }
    if stem.eq_ignore_ascii_case("msedgewebview2") {
        return Some("Edge WebView");
    }
    if stem.eq_ignore_ascii_case("brave") {
        return Some("Brave");
    }
    if stem.eq_ignore_ascii_case("opera") {
        return Some("Opera");
    }
    if stem.eq_ignore_ascii_case("vivaldi") {
        return Some("Vivaldi");
    }
    if stem.eq_ignore_ascii_case("arc") {
        return Some("Arc");
    }

    // Terminals & Editors.
    if matches_any_icase(stem, &["windowsterminal", "openconsole", "wt"]) {
        return Some("Windows Terminal");
    }
    if stem.eq_ignore_ascii_case("code") {
        return Some("VS Code");
    }
    if stem.eq_ignore_ascii_case("code - insiders") {
        return Some("VS Code Insiders");
    }
    if stem.eq_ignore_ascii_case("cursor") {
        return Some("Cursor");
    }
    if stem.eq_ignore_ascii_case("devenv") {
        return Some("Visual Studio");
    }
    if stem.eq_ignore_ascii_case("rider64") {
        return Some("Rider");
    }
    if stem.eq_ignore_ascii_case("idea64") {
        return Some("IntelliJ IDEA");
    }
    if stem.eq_ignore_ascii_case("pycharm64") {
        return Some("PyCharm");
    }
    if stem.eq_ignore_ascii_case("clion64") {
        return Some("CLion");
    }
    if stem.eq_ignore_ascii_case("rustrover64") {
        return Some("RustRover");
    }
    if stem.eq_ignore_ascii_case("notepad++") {
        return Some("Notepad++");
    }

    // Communication & Desktop Apps.
    if stem.eq_ignore_ascii_case("discord") {
        return Some("Discord");
    }
    if stem.eq_ignore_ascii_case("slack") {
        return Some("Slack");
    }
    if matches_any_icase(stem, &["whatsapp.root", "whatsapp"]) {
        return Some("WhatsApp");
    }
    if matches_any_icase(stem, &["teams", "ms-teams"]) {
        return Some("Microsoft Teams");
    }
    if stem.eq_ignore_ascii_case("telegram") {
        return Some("Telegram");
    }
    if stem.eq_ignore_ascii_case("signal") {
        return Some("Signal");
    }
    if matches_any_icase(stem, &["bitwarden", "bitwarden_plugin_authenticator"]) {
        return Some("Bitwarden");
    }
    if matches_any_icase(stem, &["spotify", "spotifylauncher"]) {
        return Some("Spotify");
    }
    if matches_any_icase(
        stem,
        &[
            "onedrive",
            "onedrive.sync.service",
            "onedrivestandaloneupdater",
        ],
    ) {
        return Some("OneDrive");
    }

    // Gaming Platforms & VR.
    if matches_any_icase(
        stem,
        &[
            "steam",
            "steamwebhelper",
            "steamservice",
            "gameoverlayui",
            "steamerrorreporter",
        ],
    ) {
        return Some("Steam");
    }
    if matches_any_icase(stem, &["epicgameslauncher", "epicwebhelper"]) {
        return Some("Epic Games");
    }
    if stem.eq_ignore_ascii_case("galaxyclient") {
        return Some("GOG Galaxy");
    }
    if matches_any_icase(
        stem,
        &[
            "xboxpcappft",
            "xboxservice",
            "gamingservices",
            "gamingservicesnet",
        ],
    ) {
        return Some("Xbox");
    }
    if matches_any_icase(stem, &["gameinputrawinputproxy", "gameinputredistservice"]) {
        return Some("GameInput");
    }
    if stem.eq_ignore_ascii_case("faceit") {
        return Some("FACEIT");
    }
    if matches_any_icase(stem, &["ovrserver_x64", "ovrredir", "ovrservicelauncher"]) {
        return Some("Oculus VR");
    }
    if stem.eq_ignore_ascii_case("virtualdesktop.service") {
        return Some("Virtual Desktop");
    }

    // Agent helper families.
    if matches_any_icase(stem, &["vibe", "vibe-app-server"]) {
        return Some("Mistral Vibe");
    }
    if matches_any_icase(
        stem,
        &[
            "codex-code-mode-host",
            "codex-computer-use-swift",
            "codex-windows-sandbox-service",
        ],
    ) {
        return Some("Codex");
    }
    if stem.eq_ignore_ascii_case("cowork-svc") {
        return Some("Claude Desktop");
    }
    if matches_any_icase(stem, &["geminiapplauncher", "geminicrashpadhandler"]) {
        return Some("Gemini");
    }
    if stem.eq_ignore_ascii_case("lm studio") {
        return Some("LM Studio");
    }

    // VPN, Hardware, Virtualization, Content.
    if matches_any_icase(
        stem,
        &[
            "nordvpn",
            "nordvpn-service",
            "nordupdateservice",
            "nordsec-threatprotection-service",
        ],
    ) {
        return Some("NordVPN");
    }
    if matches_any_icase(
        stem,
        &[
            "radeonsoftware",
            "amdrsserv",
            "amdrssrcext",
            "amdinstallmanager",
            "amdautoupdate",
            "amdow",
            "amdfendrsr",
            "auepmaster",
            "auepdu",
            "cncmd",
            "atieclxx",
            "atiesrxx",
            "cpumetricsserver",
        ],
    ) {
        return Some("AMD Radeon");
    }
    if matches_any_icase(
        stem,
        &["powerpanel personal", "ppuser", "pppd", "pppservicemonitor"],
    ) {
        return Some("PowerPanel");
    }
    if matches_any_icase(
        stem,
        &[
            "vmware",
            "vmware-vmx",
            "vmware-tray",
            "vmware-authd",
            "vmware-usbarbitrator64",
            "vmnat",
            "vmnetdhcp",
        ],
    ) {
        return Some("VMware");
    }
    if stem.eq_ignore_ascii_case("blender") {
        return Some("Blender");
    }
    if matches_any_icase(stem, &["unity", "unityhub"]) {
        return Some("Unity");
    }
    if matches_any_icase(stem, &["obs64", "obs32"]) {
        return Some("OBS Studio");
    }

    None
}

// -------------------------------------------------------------------------------------------------
// Per-tool label extractors
// -------------------------------------------------------------------------------------------------

fn pwsh_label(stem: &str, args: &[String]) -> String {
    let shell = if stem.eq_ignore_ascii_case("pwsh") {
        "pwsh"
    } else {
        "powershell"
    };

    const VALUE_FLAGS: &[&str] = &[
        "-version",
        "-v",
        "-executionpolicy",
        "-ep",
        "-windowstyle",
        "-w",
        "-inputformat",
        "-outputformat",
        "-workingdirectory",
        "-wd",
        "-configurationname",
        "-settingsfile",
        "-custompipename",
    ];

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a.eq_ignore_ascii_case("-file") || a.eq_ignore_ascii_case("-f") {
            if let Some(script) = args.get(i + 1) {
                let base = basename(script);
                if !base.is_empty() {
                    return format!("{shell} · {base}");
                }
            }
            return format!("{shell} · -File");
        }
        if a.eq_ignore_ascii_case("-command") || a.eq_ignore_ascii_case("-c") {
            if let Some(cmd) = args.get(i + 1)
                && let Some(cmdlet) = leading_pwsh_cmdlet(cmd)
            {
                if contains_ascii_icase(cmd, "-wait") && cmdlet.eq_ignore_ascii_case("get-content")
                {
                    return format!("{shell} · {cmdlet} -Wait");
                }
                return format!("{shell} · {cmdlet}");
            }
            return format!("{shell} · -Command");
        }
        if matches_any_icase(a, &["-encodedcommand", "-e", "-ec", "-enc"]) {
            return format!("{shell} · -EncodedCommand");
        }
        if matches_any_icase(a, VALUE_FLAGS) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        // Positional script file (e.g. `pwsh scripts/foo.ps1`).
        let base = basename(a);
        if !base.is_empty() {
            return format!("{shell} · {base}");
        }
        i += 1;
    }

    shell.to_string()
}

/// Recognise a leading PowerShell `Verb-Noun` cmdlet (e.g. `Get-Content`, `Invoke-RestMethod`).
fn leading_pwsh_cmdlet(cmd: &str) -> Option<&str> {
    let first = cmd.split_whitespace().next()?;
    let (verb, noun) = first.split_once('-')?;
    if verb.len() >= 2
        && noun.len() >= 2
        && verb.bytes().all(|b| b.is_ascii_alphabetic())
        && noun.bytes().all(|b| b.is_ascii_alphabetic())
    {
        Some(first)
    } else {
        None
    }
}

fn is_pwsh_wait_watcher(cmdline: Option<&str>) -> bool {
    let Some(cmd) = cmdline else {
        return false;
    };
    (contains_ascii_icase(cmd, "get-content") || contains_ascii_icase(cmd, "gc "))
        && contains_ascii_icase(cmd, "-wait")
}

fn cmd_label(cmdline: Option<&str>, args: &[String]) -> String {
    if let Some(raw) = cmdline
        && let Some(rem) = raw_cmd_after_c_or_k(raw)
    {
        let mut inner = rem.trim();
        // `cmd.exe /c ""C:\path\to\npx.cmd" --arg"` wraps the entire command in an outer pair of quotes.
        if inner.starts_with("\"\"") {
            inner = &inner[1..];
            if let Some(stripped) = inner.strip_suffix('"') {
                inner = stripped;
            }
        }
        let inner_tokens = split_cmdline(inner);
        if let Some(first) = inner_tokens.iter().find(|t| !t.is_empty()) {
            let base = basename(first);
            if !base.is_empty() {
                return format!("cmd · {base}");
            }
        }
    }

    // Fallback using pre-split args.
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a.eq_ignore_ascii_case("/c") || a.eq_ignore_ascii_case("/k") {
            if let Some(target) = args.get(i + 1) {
                let base = basename(target);
                if !base.is_empty() {
                    return format!("cmd · {base}");
                }
            }
            return "cmd".to_string();
        }
        i += 1;
    }

    "cmd".to_string()
}

/// Locate the raw substring immediately following `/c` or `/k` outside quotes in a `cmd.exe` cmdline.
fn raw_cmd_after_c_or_k(cmdline: &str) -> Option<&str> {
    let bytes = cmdline.as_bytes();
    let mut in_quotes = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if !in_quotes && b == b'/' && i + 1 < bytes.len() {
            let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            let next = bytes[i + 1];
            let after_ok = i + 2 == bytes.len() || bytes[i + 2].is_ascii_whitespace();
            if prev_ok && (next == b'c' || next == b'C' || next == b'k' || next == b'K') && after_ok
            {
                return Some(&cmdline[i + 2..]);
            }
        }
        i += 1;
    }
    None
}

fn posix_shell_label(stem: &str, args: &[String]) -> String {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            if let Some(script) = args.get(i + 1) {
                let base = basename(script);
                if !base.is_empty() {
                    return format!("{stem} · {base}");
                }
            }
            break;
        }
        if a == "-c" || (a.starts_with('-') && !a.starts_with("--") && a.ends_with('c')) {
            return format!("{stem} · -c");
        }
        if matches!(a, "-o" | "+o" | "--rcfile" | "--init-file") {
            i += 2;
            continue;
        }
        if a.starts_with('-') || a.starts_with('+') {
            i += 1;
            continue;
        }
        let base = basename(a);
        if !base.is_empty() {
            return format!("{stem} · {base}");
        }
        i += 1;
    }
    stem.to_string()
}

fn python_label(stem: &str, args: &[String]) -> String {
    if let Some(module) = find_python_module(args) {
        return format!("{stem} · {module}");
    }
    if has_python_inline_code(args) {
        return format!("{stem} · -c");
    }
    if let Some(script) = find_python_script(args) {
        let base = strip_exe_suffix(basename(script));
        if !base.is_empty() {
            return format!("{stem} · {base}");
        }
    }
    stem.to_string()
}

fn find_python_module(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-m" {
            return args
                .get(i + 1)
                .map(String::as_str)
                .filter(|s| !s.is_empty());
        }
        if let Some(rest) = a.strip_prefix("-m")
            && !rest.is_empty()
        {
            return Some(rest);
        }
        if a == "-c" {
            return None;
        }
        if matches!(a, "-W" | "-X" | "--check-hash-based-pycs") {
            i += 2;
            continue;
        }
        if !a.starts_with('-') {
            return None;
        }
        i += 1;
    }
    None
}

fn has_python_inline_code(args: &[String]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-c" || a.starts_with("-c") {
            return true;
        }
        if a == "-m" || a.starts_with("-m") {
            return false;
        }
        if matches!(a, "-W" | "-X" | "--check-hash-based-pycs") {
            i += 2;
            continue;
        }
        if !a.starts_with('-') {
            return false;
        }
        i += 1;
    }
    false
}

fn find_python_script(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-m" || a.starts_with("-m") || a == "-c" || a.starts_with("-c") {
            return None;
        }
        if matches!(a, "-W" | "-X" | "--check-hash-based-pycs") {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if !a.is_empty() {
            return Some(a);
        }
        i += 1;
    }
    None
}

fn find_node_script(args: &[String]) -> Option<(usize, &str)> {
    const VALUE_FLAGS: &[&str] = &[
        "-r",
        "--require",
        "--import",
        "--loader",
        "--conditions",
        "-C",
        "--env-file",
        "--env-file-if-exists",
        "--redirect-warnings",
        "--diagnostic-dir",
        "--cpu-prof-dir",
        "--heap-prof-dir",
    ];
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(a, "-e" | "--eval" | "-p" | "--print") {
            return None;
        }
        if VALUE_FLAGS.contains(&a) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if !a.is_empty() {
            return Some((i, a));
        }
        i += 1;
    }
    None
}

fn node_label(args: &[String]) -> String {
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "-e" | "--eval" | "-p" | "--print"))
    {
        return "node · -e".to_string();
    }
    if let Some((_, script)) = find_node_script(args) {
        let base = basename(script);
        if !base.is_empty() {
            return format!("node · {base}");
        }
    }
    "node".to_string()
}

fn deno_bun_label(stem: &str, args: &[String]) -> String {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if a.eq_ignore_ascii_case("run") {
            for next in &args[i + 1..] {
                if !next.starts_with('-') && !next.is_empty() {
                    let base = basename(next);
                    if !base.is_empty() {
                        return format!("{stem} · {base}");
                    }
                }
            }
            return format!("{stem} run");
        }
        let base = basename(a);
        if !base.is_empty() {
            return format!("{stem} · {base}");
        }
        i += 1;
    }
    stem.to_string()
}

fn uv_label(args: &[String]) -> String {
    const UV_GLOBAL_VALUE_FLAGS: &[&str] = &[
        "--directory",
        "--project",
        "--config-file",
        "--cache-dir",
        "--python-preference",
        "--color",
    ];
    const UV_RUN_VALUE_FLAGS: &[&str] = &[
        "--with",
        "--with-editable",
        "--with-requirements",
        "--python",
        "-p",
        "--directory",
        "--project",
        "--env-file",
        "--from",
        "--package",
        "--python-preference",
    ];

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if matches_any_icase(a, UV_GLOBAL_VALUE_FLAGS) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if a.eq_ignore_ascii_case("run") {
            return uv_run_target("uv", &args[i + 1..], UV_RUN_VALUE_FLAGS);
        }
        if a.eq_ignore_ascii_case("tool") {
            let mut j = i + 1;
            if args
                .get(j)
                .is_some_and(|s| matches_any_icase(s, &["run", "uvx"]))
            {
                j += 1;
                return uv_tool_target("uv", &args[j..], UV_RUN_VALUE_FLAGS);
            }
            if let Some(sub) = args.get(j) {
                return format!("uv tool {sub}");
            }
            return "uv tool".to_string();
        }
        return format!("uv {a}");
    }
    "uv".to_string()
}

fn uvx_label(args: &[String]) -> String {
    const UVX_VALUE_FLAGS: &[&str] = &[
        "--from",
        "--with",
        "--with-editable",
        "--with-requirements",
        "--python",
        "-p",
        "--python-preference",
        "--directory",
        "--cache-dir",
        "--index-url",
    ];
    uv_tool_target("uvx", args, UVX_VALUE_FLAGS)
}

fn uv_run_target(prefix: &str, args: &[String], value_flags: &[&str]) -> String {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if matches_any_icase(a, value_flags) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        let base = strip_exe_suffix(basename(a));
        if matches_any_icase(base, &["python", "python3"]) {
            let py_rest = &args[i + 1..];
            if let Some(m) = find_python_module(py_rest) {
                return format!("{prefix} · {m}");
            }
            if let Some(script) = find_python_script(py_rest) {
                let sbase = strip_exe_suffix(basename(script));
                if !sbase.is_empty() {
                    return format!("{prefix} · {sbase}");
                }
            }
        }
        if !base.is_empty() {
            return format!("{prefix} · {base}");
        }
        i += 1;
    }
    format!("{prefix} run")
}

fn uv_tool_target(prefix: &str, args: &[String], value_flags: &[&str]) -> String {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if matches_any_icase(a, value_flags) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        let pkg = strip_pkg_version(basename(a));
        if !pkg.is_empty() {
            return format!("{prefix} · {pkg}");
        }
        i += 1;
    }
    prefix.to_string()
}

fn strip_pkg_version(spec: &str) -> &str {
    let mut end = spec.len();
    for sep in ["==", ">=", "<=", "~=", "@"] {
        if let Some(idx) = spec.find(sep)
            && idx > 0
            && idx < end
        {
            end = idx;
        }
    }
    &spec[..end]
}

fn tail_follow_flag(args: &[String]) -> Option<&'static str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            break;
        }
        if a == "-F" {
            return Some("-F");
        }
        if a == "-f" || a == "--follow" || a.starts_with("--follow=") {
            return Some("-f");
        }
        if a == "-n" || a == "-c" || a == "-s" || a == "--lines" || a == "--bytes" || a == "--pid" {
            i += 2;
            continue;
        }
        // Combined short flags like `-qF` or `-qf` (skip `-n0`, `-c10`, etc.).
        if a.starts_with('-')
            && !a.starts_with("--")
            && !a.starts_with("-n")
            && !a.starts_with("-c")
        {
            if a.contains('F') {
                return Some("-F");
            }
            if a.contains('f') {
                return Some("-f");
            }
        }
        i += 1;
    }
    None
}

fn tail_label(args: &[String]) -> String {
    let flag = tail_follow_flag(args);
    let mut files: Vec<&str> = Vec::new();
    let mut i = 0;
    let mut after_dd = false;

    while i < args.len() {
        let a = args[i].as_str();
        if !after_dd {
            if a == "--" {
                after_dd = true;
                i += 1;
                continue;
            }
            if matches!(
                a,
                "-n" | "-c"
                    | "-s"
                    | "--lines"
                    | "--bytes"
                    | "--sleep-interval"
                    | "--pid"
                    | "--max-unchanged-stats"
            ) {
                i += 2;
                continue;
            }
            if a.starts_with('-') {
                i += 1;
                continue;
            }
        }
        let base = basename(a);
        if !base.is_empty() {
            files.push(base);
        }
        i += 1;
    }

    match (flag, files.as_slice()) {
        (Some(fl), [only]) => format!("tail {fl} {only}"),
        (Some(fl), [first, rest @ ..]) => format!("tail {fl} {first} (+{})", rest.len()),
        (Some(fl), []) => format!("tail {fl}"),
        (None, [only]) => format!("tail {only}"),
        (None, [first, rest @ ..]) => format!("tail {first} (+{})", rest.len()),
        (None, []) => "tail".to_string(),
    }
}

fn cargo_label(args: &[String]) -> String {
    const VALUE_FLAGS: &[&str] = &["-C", "--color", "--config", "-Z", "--manifest-path"];
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        // Skip rustup toolchain selector (`+nightly`, `+stable`).
        if a.starts_with('+') {
            i += 1;
            continue;
        }
        if matches_any_icase(a, VALUE_FLAGS) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if is_subcommand_token(a) {
            return format!("cargo {a}");
        }
        break;
    }
    "cargo".to_string()
}

fn git_label(args: &[String]) -> String {
    const VALUE_FLAGS: &[&str] = &[
        "-C",
        "-c",
        "--git-dir",
        "--work-tree",
        "--namespace",
        "--super-prefix",
        "--config-env",
    ];
    if let Some(sub) = first_subcommand(args, VALUE_FLAGS) {
        return format!("git {sub}");
    }
    "git".to_string()
}

fn dotnet_label(args: &[String]) -> String {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if ends_with_icase(a, ".dll") || a.contains('\\') || a.contains('/') {
            let base = basename(a);
            if !base.is_empty() {
                return format!("dotnet · {base}");
            }
        }
        if is_subcommand_token(a) {
            return format!("dotnet {a}");
        }
        break;
    }
    "dotnet".to_string()
}

fn java_label(stem: &str, args: &[String]) -> String {
    const VALUE_FLAGS: &[&str] = &["-cp", "-classpath", "--class-path", "-p", "--module-path"];
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-jar" {
            if let Some(jar) = args.get(i + 1) {
                let base = basename(jar);
                if !base.is_empty() {
                    return format!("{stem} · {base}");
                }
            }
            return stem.to_string();
        }
        if VALUE_FLAGS.contains(&a) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        let base = basename(a);
        if !base.is_empty() {
            return format!("{stem} · {base}");
        }
        i += 1;
    }
    stem.to_string()
}

// -------------------------------------------------------------------------------------------------
// Chromium / Electron subprocess detection
// -------------------------------------------------------------------------------------------------

fn chromium_subproc_label(args: &[String]) -> Option<&'static str> {
    let kind = find_flag_value(args, &["--type"])?;
    if kind.eq_ignore_ascii_case("gpu-process") {
        return Some("gpu");
    }
    if kind.eq_ignore_ascii_case("renderer") {
        return Some("renderer");
    }
    if kind.eq_ignore_ascii_case("crashpad-handler") {
        return Some("crashpad");
    }
    if kind.eq_ignore_ascii_case("zygote") {
        return Some("zygote");
    }
    if kind.eq_ignore_ascii_case("ppapi") {
        return Some("plugin");
    }
    if kind.eq_ignore_ascii_case("broker") {
        return Some("broker");
    }
    if kind.eq_ignore_ascii_case("utility") {
        if let Some(sub) = find_flag_value(args, &["--utility-sub-type"]) {
            if contains_ascii_icase(sub, "network") {
                return Some("network");
            }
            if contains_ascii_icase(sub, "audio") {
                return Some("audio");
            }
            if contains_ascii_icase(sub, "storage") {
                return Some("storage");
            }
            if contains_ascii_icase(sub, "node") {
                return Some("node");
            }
            if contains_ascii_icase(sub, "video") {
                return Some("video");
            }
            if contains_ascii_icase(sub, "media") {
                return Some("media");
            }
            if contains_ascii_icase(sub, "model") {
                return Some("model");
            }
        }
        return Some("utility");
    }
    Some("helper")
}

// -------------------------------------------------------------------------------------------------
// Command-line & string utilities
// -------------------------------------------------------------------------------------------------

fn parse_args(f: &ProcFacts<'_>) -> Vec<String> {
    let Some(raw) = f.cmdline else {
        return Vec::new();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // Handle unquoted argv[0] containing spaces by stripping `exe_path` when it matches the prefix.
    if !trimmed.starts_with('"')
        && let Some(exe) = f.exe_path
        && let Some(rest) = strip_unquoted_exe_prefix(trimmed, exe)
    {
        return split_cmdline(rest);
    }

    let mut tokens = split_cmdline(trimmed);
    if tokens.is_empty() {
        return tokens;
    }

    let stem = image_stem(f.image);
    // A program can rename itself, so its first argument may only match its path.
    let is_program = |exe| paths_eq_icase(strip_nt_prefix(&tokens[0]), strip_nt_prefix(exe));
    if looks_like_argv0(&tokens[0], stem) || f.exe_path.is_some_and(is_program) {
        tokens.remove(0);
    }
    tokens
}

fn strip_unquoted_exe_prefix<'a>(cmdline: &'a str, exe_path: &str) -> Option<&'a str> {
    let cmd_clean = strip_nt_prefix(cmdline);
    let exe_clean = strip_nt_prefix(exe_path);
    if exe_clean.is_empty() || cmd_clean.len() < exe_clean.len() {
        return None;
    }
    if !cmd_clean.is_char_boundary(exe_clean.len()) {
        return None;
    }
    let (head, tail) = cmd_clean.split_at(exe_clean.len());
    if !paths_eq_icase(head, exe_clean) {
        return None;
    }
    if tail.is_empty() || tail.starts_with(|c: char| c.is_ascii_whitespace()) {
        Some(tail.trim_start())
    } else {
        None
    }
}

fn looks_like_argv0(tok: &str, image_stem: &str) -> bool {
    if tok.is_empty() {
        return false;
    }
    // Windows switches like `/silentConfig` or `-ForShowProgress` are arguments, not argv[0].
    if tok.starts_with('-') {
        return false;
    }
    if tok.starts_with('/') && !tok[1..].contains('/') && !ends_with_icase(tok, ".exe") {
        return false;
    }

    let tok_base = strip_exe_suffix(basename(tok));
    if image_names_file(image_stem, tok_base) {
        return true;
    }
    if ends_with_icase(tok, ".exe") {
        return true;
    }
    // Unix-style aliases (e.g. `python3` for `python.exe`, `sh` for `bash.exe`).
    if image_stem.eq_ignore_ascii_case("python") && starts_with_icase(tok_base, "python") {
        return true;
    }
    false
}

/// Join arguments into the one-line form the rules read, for a platform that reports them separately.
/// An argument that is empty or contains whitespace or a quote is quoted, so that text inside it
/// cannot be read as a separate argument.
pub fn join_cmdline<'a>(args: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for (i, arg) in args.into_iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if !arg.is_empty() && !arg.contains(|c: char| c.is_ascii_whitespace() || c == '"') {
            out.push_str(arg);
            continue;
        }
        out.push('"');
        // Backslashes are literal unless a quote follows them.
        let mut slashes = 0;
        for c in arg.chars() {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    out.extend(std::iter::repeat_n('\\', slashes + 1));
                    slashes = 0;
                }
                _ => slashes = 0,
            }
            out.push(c);
        }
        out.extend(std::iter::repeat_n('\\', slashes));
        out.push('"');
    }
    out
}

/// Split a command line into arguments following `CommandLineToArgvW` backslash/quote rules.
/// Tolerates truncated command lines with unclosed quotes without panicking.
fn split_cmdline(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = input.chars().peekable();

    while let Some(&c) = chars.peek() {
        if c.is_ascii_whitespace() {
            chars.next();
            continue;
        }

        let mut arg = String::new();
        let mut in_quotes = false;

        while let Some(ch) = chars.next() {
            if ch == '\\' {
                let mut slashes = 1usize;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    slashes += 1;
                }
                if chars.peek() == Some(&'"') {
                    for _ in 0..(slashes / 2) {
                        arg.push('\\');
                    }
                    if slashes % 2 == 1 {
                        chars.next();
                        arg.push('"');
                    } else {
                        chars.next();
                        in_quotes = !in_quotes;
                    }
                } else {
                    for _ in 0..slashes {
                        arg.push('\\');
                    }
                }
            } else if ch == '"' {
                in_quotes = !in_quotes;
            } else if !in_quotes && ch.is_ascii_whitespace() {
                break;
            } else {
                arg.push(ch);
            }
        }

        out.push(arg);
    }

    out
}

fn image_stem(image: &str) -> &str {
    let trimmed = image.trim();
    if trimmed.is_empty() {
        return "unknown";
    }
    let stem = strip_exe_suffix(trimmed);
    if stem.is_empty() { "unknown" } else { stem }
}

/// The image stem the role rules match. Claude Code's native installer runs each release from
/// `…/claude/versions/<version>`, so its image is the version (`2.1.334`) rather than `claude`.
/// Security flags keep using the reported image.
fn rule_stem<'a>(f: &ProcFacts<'a>) -> &'a str {
    let stem = image_stem(f.image);
    if is_claude_release_binary(stem, f.exe_path) {
        "claude"
    } else {
        stem
    }
}

/// Linux reports at most 15 bytes of a process name (`TASK_COMM_LEN` less its terminator).
const LINUX_COMM_MAX: usize = 15;

/// True when the executable is `…/claude/versions/<release>` and the image names that file.
fn is_claude_release_binary(stem: &str, exe_path: Option<&str>) -> bool {
    if !stem.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let Some(path) = exe_path else {
        return false;
    };
    let mut segments = strip_nt_prefix(path.trim()).rsplit(['\\', '/']);
    let Some(file) = segments.next().map(strip_exe_suffix) else {
        return false;
    };
    is_release_version(file)
        && image_names_file(stem, file)
        && segments
            .next()
            .is_some_and(|dir| dir.eq_ignore_ascii_case("versions"))
        && segments
            .next()
            .is_some_and(|dir| dir.eq_ignore_ascii_case("claude"))
}

/// The image is the file name, or the first 15 bytes of a longer one as Linux reports it.
fn image_names_file(stem: &str, file: &str) -> bool {
    stem.eq_ignore_ascii_case(file)
        || (stem.len() == LINUX_COMM_MAX
            && file.len() > LINUX_COMM_MAX
            && starts_with_icase(file, stem))
}

/// `2.1.334`, `2.2.0-beta.1` or `2.2.0+build.5`: two or more dot-separated numbers, then an
/// optional `-` or `+` suffix of letters, digits, dots, hyphens and plus signs.
fn is_release_version(s: &str) -> bool {
    let (numbers, suffix) = s.split_at(s.find(['-', '+']).unwrap_or(s.len()));
    let mut count = 0;
    for part in numbers.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        count += 1;
    }
    count >= 2
        && suffix.len() != 1
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

fn strip_exe_suffix(s: &str) -> &str {
    if ends_with_icase(s, ".exe") {
        &s[..s.len() - 4]
    } else {
        s
    }
}

fn strip_nt_prefix(s: &str) -> &str {
    if s.len() >= 8 && s.is_char_boundary(8) && s[..8].eq_ignore_ascii_case(r"\\?\UNC\") {
        &s[8..]
    } else if let Some(rest) = s
        .strip_prefix(r"\\?\")
        .or_else(|| s.strip_prefix(r"\??\"))
        .or_else(|| s.strip_prefix(r"\\.\"))
    {
        rest
    } else {
        s
    }
}

fn basename(raw: &str) -> &str {
    let s = raw.trim().trim_matches(['"', '\'']);
    let s = strip_nt_prefix(s);
    let s = s.trim_end_matches(['\\', '/']);
    match s.rfind(['\\', '/']) {
        Some(idx) => &s[idx + 1..],
        None => s,
    }
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return "unknown".to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    let cut_chars = max_chars.saturating_sub(1);
    let byte_idx = trimmed
        .char_indices()
        .nth(cut_chars)
        .map_or(trimmed.len(), |(i, _)| i);
    let mut out = trimmed[..byte_idx].trim_end().to_string();
    out.push('…');
    out
}

fn first_n_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn find_flag_value<'a>(args: &'a [String], flags: &[&str]) -> Option<&'a str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        for &flag in flags {
            if a.eq_ignore_ascii_case(flag) {
                return args
                    .get(i + 1)
                    .map(String::as_str)
                    .filter(|s| !s.is_empty());
            }
            if a.len() > flag.len()
                && a.is_char_boundary(flag.len())
                && a[..flag.len()].eq_ignore_ascii_case(flag)
                && a.as_bytes()[flag.len()] == b'='
            {
                let val = &a[flag.len() + 1..];
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
        i += 1;
    }
    None
}

fn first_subcommand<'a>(args: &'a [String], value_flags: &[&str]) -> Option<&'a str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if matches_any_icase(a, value_flags) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if is_subcommand_token(a) {
            return Some(a);
        }
        return None;
    }
    None
}

fn is_subcommand_token(tok: &str) -> bool {
    !tok.is_empty()
        && tok.len() <= 24
        && tok
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn strip_flag_eq_icase<'a>(arg: &'a str, prefix: &str) -> Option<&'a str> {
    if arg.len() >= prefix.len()
        && arg.is_char_boundary(prefix.len())
        && arg[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&arg[prefix.len()..])
    } else {
        None
    }
}

fn matches_any_icase(s: &str, candidates: &[&str]) -> bool {
    candidates.iter().any(|c| s.eq_ignore_ascii_case(c))
}

fn starts_with_icase(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn ends_with_icase(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len()
        && s.is_char_boundary(s.len() - suffix.len())
        && s[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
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

fn paths_eq_icase(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .all(|(x, y)| path_byte_eq_icase(x, y))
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

fn has_path_segment_icase(path: &str, segment: &str) -> bool {
    path.split(['\\', '/'])
        .any(|part| part.eq_ignore_ascii_case(segment))
}

fn extract_folder_after_marker(path: &str, marker: &str) -> Option<String> {
    let h = path.as_bytes();
    let n = marker.as_bytes();
    if n.is_empty() || n.len() > h.len() {
        return None;
    }
    let pos = h.windows(n.len()).position(|w| {
        w.iter()
            .zip(n.iter())
            .all(|(&a, &b)| path_byte_eq_icase(a, b))
    })?;
    let rest = &path[pos + n.len()..];
    let folder = rest.split(['\\', '/']).next()?.trim();
    if folder.is_empty() {
        None
    } else {
        Some(folder.to_string())
    }
}

// -------------------------------------------------------------------------------------------------
// Unit tests
// -------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn proc_facts<'a>(
        image: &'a str,
        exe_path: Option<&'a str>,
        cmdline: Option<&'a str>,
    ) -> ProcFacts<'a> {
        ProcFacts {
            pid: 1234,
            parent_pid: 100,
            image,
            exe_path,
            cmdline,
            session_id: 1,
            system_root: None,
            windows: true,
        }
    }

    // -- Agents -----------------------------------------------------------------------------------

    #[test]
    fn claude_cli_bare_and_resume_classify_as_claude_code() {
        let bare = classify(&proc_facts(
            "claude.exe",
            Some(r"C:\Users\me\.local\bin\claude.exe"),
            Some(r#""C:\Users\me\.local\bin\claude.exe""#),
        ));
        assert_eq!(bare.role, Role::Agent(AgentKind::ClaudeCode));
        assert_eq!(bare.app_name, "Claude Code");
        assert_eq!(bare.label, "claude");
        assert_eq!(bare.agent_detail, None);

        let resumed = classify(&proc_facts(
            "claude.exe",
            Some(r"C:\Users\me\.local\bin\claude.exe"),
            Some(r#""C:\Users\me\.local\bin\claude.exe" --resume"#),
        ));
        assert_eq!(resumed.role, Role::Agent(AgentKind::ClaudeCode));
        assert_eq!(resumed.agent_detail.as_deref(), Some("resume"));
        assert_eq!(resumed.label, "claude · resume");
    }

    #[test]
    fn claude_native_install_named_after_its_version_classifies_as_claude_code() {
        // The native installer runs each release from `…/claude/versions/<version>`, so the
        // collectors report the version as the image name.
        let mac = classify(&proc_facts(
            "2.1.334",
            Some("/Users/user/.local/share/claude/versions/2.1.334"),
            None,
        ));
        assert_eq!(mac.role, Role::Agent(AgentKind::ClaudeCode));
        assert_eq!(mac.app_name, "Claude Code");
        assert_eq!(mac.label, "claude");
        assert_eq!(mac.agent_detail, None);

        let linux = classify(&proc_facts(
            "2.1.334",
            Some("/home/user/.local/share/claude/versions/2.1.334"),
            Some("/home/user/.local/share/claude/versions/2.1.334 --resume"),
        ));
        assert_eq!(linux.role, Role::Agent(AgentKind::ClaudeCode));
        assert_eq!(linux.agent_detail.as_deref(), Some("resume"));
        assert_eq!(linux.label, "claude · resume");

        let windows = classify(&proc_facts(
            "2.1.334.exe",
            Some(r"C:\Users\me\.local\share\claude\versions\2.1.334.exe"),
            None,
        ));
        assert_eq!(windows.role, Role::Agent(AgentKind::ClaudeCode));
        assert_eq!(windows.app_name, "Claude Code");
    }

    #[test]
    fn version_named_images_outside_a_claude_release_folder_stay_plain() {
        for (image, exe_path) in [
            ("2.1.334", None),
            ("2.1.334", Some("/home/user/tools/versions/2.1.334")),
            ("2.1.334", Some("/home/user/.local/share/claude/2.1.334")),
            (
                "2.1.334",
                Some("/home/user/.local/share/claude-tools/versions/2.1.334"),
            ),
            (
                "2.1.334",
                Some("/home/user/.local/share/claude/versions/2.1.335"),
            ),
            ("node", Some("/home/user/.local/share/claude/versions/node")),
        ] {
            let class = classify(&proc_facts(image, exe_path, None));
            assert_eq!(class.role, Role::Plain, "{image} at {exe_path:?}");
        }
    }

    #[test]
    fn claude_release_names_must_be_dotted_numbers_with_an_optional_suffix() {
        for name in ["2.2.0-beta.1", "2.2.0+build.5", "10.0"] {
            let exe = format!("/home/user/.local/share/claude/versions/{name}");
            let class = classify(&proc_facts(name, Some(&exe), None));
            assert_eq!(class.role, Role::Agent(AgentKind::ClaudeCode), "{name}");
        }
        for name in [
            "1.sh", "1.foo", "2..", "2.", ".2.1", "2", "2.1.x", "2.1.334-",
        ] {
            let exe = format!("/home/user/.local/share/claude/versions/{name}");
            let class = classify(&proc_facts(name, Some(&exe), None));
            assert_eq!(class.role, Role::Plain, "{name}");
        }
    }

    #[test]
    fn claude_release_with_a_symlink_argv0_keeps_its_detail() {
        // Started through the `~/.local/bin/claude` link, so argv[0] differs from the image.
        let class = classify(&proc_facts(
            "2.1.334",
            Some("/home/user/.local/share/claude/versions/2.1.334"),
            Some("claude --resume"),
        ));
        assert_eq!(class.role, Role::Agent(AgentKind::ClaudeCode));
        assert_eq!(class.agent_detail.as_deref(), Some("resume"));
    }

    #[test]
    fn linux_truncated_claude_release_names_match_their_full_file_name() {
        // Linux reports at most 15 bytes of a process name.
        let exe = "/home/user/.local/share/claude/versions/2.1.334-beta.123";
        let truncated = classify(&proc_facts(
            "2.1.334-beta.12",
            Some(exe),
            Some("claude --resume"),
        ));
        assert_eq!(truncated.role, Role::Agent(AgentKind::ClaudeCode));
        assert_eq!(truncated.agent_detail.as_deref(), Some("resume"));

        // Only a full 15-byte prefix counts as truncation.
        let short = classify(&proc_facts("2.1.334-beta.1", Some(exe), None));
        assert_eq!(short.role, Role::Plain);
        let other = classify(&proc_facts("2.1.335-beta.12", Some(exe), None));
        assert_eq!(other.role, Role::Plain);
    }

    #[test]
    fn claude_desktop_main_is_agent_and_electron_helpers_roll_up_as_plain() {
        let main = classify(&proc_facts(
            "claude.exe",
            Some(
                r"C:\Program Files\WindowsApps\Claude_18.35363.2.0_x64__pzs8sxrjxfjjc\app\claude.exe",
            ),
            Some(
                r#""C:\Program Files\WindowsApps\Claude_18.35363.2.0_x64__pzs8sxrjxfjjc\app\claude.exe""#,
            ),
        ));
        assert_eq!(main.role, Role::Agent(AgentKind::ClaudeCode));
        assert_eq!(main.agent_detail.as_deref(), Some("Desktop"));

        let renderer = classify(&proc_facts(
            "claude.exe",
            Some(
                r"C:\Program Files\WindowsApps\Claude_18.35363.2.0_x64__pzs8sxrjxfjjc\app\claude.exe",
            ),
            Some(
                r#""C:\Program Files\WindowsApps\Claude_18.35363.2.0_x64__pzs8sxrjxfjjc\app\claude.exe" --type=renderer"#,
            ),
        ));
        assert_eq!(renderer.role, Role::Plain);
        assert_eq!(renderer.label, "claude · renderer");
        assert_eq!(renderer.app_name, "Claude Desktop");
    }

    #[test]
    fn node_running_claude_code_classifies_as_claude_code() {
        let c = classify(&proc_facts(
            "node.exe",
            Some(r"C:\Program Files\nodejs\node.exe"),
            Some(
                r#""C:\Program Files\nodejs\node.exe" "C:\Users\me\AppData\Roaming\npm\node_modules\@anthropic-ai\claude-code\cli.js" -p --model opus"#,
            ),
        ));
        assert_eq!(c.role, Role::Agent(AgentKind::ClaudeCode));
        assert_eq!(c.agent_detail.as_deref(), Some("headless, model opus"));
        assert_eq!(c.app_name, "Claude Code");
    }

    #[test]
    fn agy_extracts_conversation_resume_headless_and_model_details() {
        let conv = classify(&proc_facts(
            "agy.exe",
            Some(r"C:\Users\me\AppData\Local\agy\bin\agy.exe"),
            Some(
                r#""C:\Users\me\AppData\Local\agy\bin\agy.exe" --conversation=1a2b3c4d-1111-4444-8888-000000000001"#,
            ),
        ));
        assert_eq!(conv.role, Role::Agent(AgentKind::Antigravity));
        assert_eq!(conv.agent_detail.as_deref(), Some("conv 1a2b3c4d"));
        assert_eq!(conv.label, "agy · conv 1a2b3c4d");

        let resumed = classify(&proc_facts(
            "agy.exe",
            Some(r"C:\Users\me\AppData\Local\agy\bin\agy.exe"),
            Some(
                r#""C:\Users\me\AppData\Local\agy\bin\agy.exe" --resume 2b3c4d5e-2222-4444-8888-000000000002"#,
            ),
        ));
        assert_eq!(resumed.role, Role::Agent(AgentKind::Antigravity));
        assert_eq!(resumed.agent_detail.as_deref(), Some("conv 2b3c4d5e"));

        let headless_model = classify(&proc_facts(
            "agy.exe",
            Some(r"C:\Users\me\AppData\Local\agy\bin\agy.exe"),
            Some(r#"agy.exe -r abcdef12-9999 -p --model gemini-4-neon"#),
        ));
        assert_eq!(headless_model.role, Role::Agent(AgentKind::Antigravity));
        assert_eq!(
            headless_model.agent_detail.as_deref(),
            Some("conv abcdef12, headless, model gemini-4-neon")
        );
    }

    #[test]
    fn codex_extracts_app_server_daemon_and_subcommands_after_config_flags() {
        let daemon = classify(&proc_facts(
            "codex.exe",
            Some(r"C:\Users\me\.codex\bin\codex.exe"),
            Some(r#""\\?\C:\Users\me\.codex\bin\codex.exe" app-server --listen unix://"#),
        ));
        assert_eq!(daemon.role, Role::Agent(AgentKind::Codex));
        assert_eq!(daemon.agent_detail.as_deref(), Some("app-server daemon"));

        let with_cfg = classify(&proc_facts(
            "codex.exe",
            Some(r"C:\Program Files\WindowsApps\OpenAI.Codex\codex.exe"),
            Some(
                r#""C:\Program Files\WindowsApps\OpenAI.Codex\codex.exe" -c features.prefer_mxc=true -c "forced_login_method=\"chatgpt\"" exec-server --concurrent-requests 32"#,
            ),
        ));
        assert_eq!(with_cfg.role, Role::Agent(AgentKind::Codex));
        assert_eq!(with_cfg.agent_detail.as_deref(), Some("exec-server"));

        let exec_cmd = classify(&proc_facts(
            "codex.exe",
            None,
            Some("codex.exe exec --full-auto"),
        ));
        assert_eq!(exec_cmd.role, Role::Agent(AgentKind::Codex));
        assert_eq!(exec_cmd.agent_detail.as_deref(), Some("exec"));
    }

    #[test]
    fn other_agents_and_local_model_servers_classify_correctly() {
        let vibe_cli = classify(&proc_facts(
            "vibe.exe",
            None,
            Some("vibe.exe -p --model large-4"),
        ));
        assert_eq!(vibe_cli.role, Role::Agent(AgentKind::MistralVibe));
        assert_eq!(
            vibe_cli.agent_detail.as_deref(),
            Some("headless, model large-4")
        );

        let vibe_srv = classify(&proc_facts("vibe-app-server.exe", None, None));
        assert_eq!(vibe_srv.role, Role::Agent(AgentKind::MistralVibe));
        assert_eq!(vibe_srv.agent_detail.as_deref(), Some("app-server"));

        let gemini_exe = classify(&proc_facts("gemini.exe", None, Some("gemini.exe -p")));
        assert_eq!(gemini_exe.role, Role::Agent(AgentKind::GeminiCli));
        assert_eq!(gemini_exe.agent_detail.as_deref(), Some("headless"));

        let gemini_node = classify(&proc_facts(
            "node.exe",
            None,
            Some(r#"node.exe C:\npm\node_modules\@google\gemini-cli\dist\index.js --model pro"#),
        ));
        assert_eq!(gemini_node.role, Role::Agent(AgentKind::GeminiCli));
        assert_eq!(gemini_node.agent_detail.as_deref(), Some("model pro"));

        let cursor_agent = classify(&proc_facts("cursor-agent.exe", None, None));
        assert_eq!(cursor_agent.role, Role::Agent(AgentKind::Cursor));

        let cursor_editor = classify(&proc_facts("Cursor.exe", None, None));
        assert_eq!(cursor_editor.role, Role::Plain);
        assert_eq!(cursor_editor.tool, ToolKind::Editor);

        let ollama = classify(&proc_facts(
            "ollama.exe",
            None,
            Some("ollama.exe run qwen3:32b"),
        ));
        assert_eq!(ollama.role, Role::Agent(AgentKind::LocalModel));
        assert_eq!(ollama.agent_detail.as_deref(), Some("run qwen3:32b"));

        let ollama_app = classify(&proc_facts("ollama app.exe", None, None));
        assert_eq!(ollama_app.role, Role::Agent(AgentKind::LocalModel));

        let llama = classify(&proc_facts(
            "llama-server.exe",
            None,
            Some(r#"llama-server.exe -m D:\models\qwen3.gguf --port 8080"#),
        ));
        assert_eq!(llama.role, Role::Agent(AgentKind::LocalModel));
        assert_eq!(llama.agent_detail.as_deref(), Some("qwen3.gguf"));

        let lm_studio = classify(&proc_facts("LM Studio.exe", None, None));
        assert_eq!(lm_studio.role, Role::Agent(AgentKind::LocalModel));

        for (exe, expected_app) in [
            ("aider.exe", "Aider"),
            ("opencode.exe", "OpenCode"),
            ("goose.exe", "Goose"),
            ("kimi.exe", "Kimi"),
        ] {
            let c = classify(&proc_facts(exe, None, None));
            assert_eq!(c.role, Role::Agent(AgentKind::OtherAi), "{exe}");
            assert_eq!(c.app_name, expected_app, "{exe}");
        }
    }

    // -- Games vs Game Clients --------------------------------------------------------------------

    #[test]
    fn steam_game_extracts_folder_title_while_steam_client_stays_app() {
        let game = classify(&proc_facts(
            "NuclearOption.exe",
            Some(r"D:\SteamLibrary\steamapps\common\Nuclear Option\NuclearOption.exe"),
            None,
        ));
        assert_eq!(game.role, Role::Game);
        assert_eq!(game.game_title.as_deref(), Some("Nuclear Option"));
        assert_eq!(game.app_name, "Nuclear Option");
        assert_eq!(game.label, "Nuclear Option");

        let known_without_path = classify(&proc_facts("NuclearOption.exe", None, None));
        assert_eq!(known_without_path.role, Role::Game);
        assert_eq!(
            known_without_path.game_title.as_deref(),
            Some("Nuclear Option")
        );

        let epic_game = classify(&proc_facts(
            "Game-Win64.exe",
            Some(r"C:\Program Files\Epic Games\Alan Wake 2\Game-Win64.exe"),
            None,
        ));
        assert_eq!(epic_game.role, Role::Game);
        assert_eq!(epic_game.game_title.as_deref(), Some("Alan Wake 2"));

        let gog_game = classify(&proc_facts(
            "game.exe",
            Some(r"E:\GOG Galaxy\Games\Cyberpunk 2077\bin\x64\game.exe"),
            None,
        ));
        assert_eq!(gog_game.role, Role::Game);
        assert_eq!(gog_game.game_title.as_deref(), Some("Cyberpunk 2077"));

        let xbox_game = classify(&proc_facts(
            "game.exe",
            Some(r"C:\XboxGames\Starfield\Content\game.exe"),
            None,
        ));
        assert_eq!(xbox_game.role, Role::Game);
        assert_eq!(xbox_game.game_title.as_deref(), Some("Starfield"));

        let riot_game = classify(&proc_facts(
            "League of Legends.exe",
            Some(r"C:\Riot Games\League of Legends\Game\League of Legends.exe"),
            None,
        ));
        assert_eq!(riot_game.role, Role::Game);
        assert_eq!(riot_game.game_title.as_deref(), Some("League of Legends"));

        let steam_client = classify(&proc_facts(
            "steam.exe",
            Some(r"C:\Program Files (x86)\Steam\steam.exe"),
            None,
        ));
        assert_eq!(steam_client.role, Role::Plain);
        assert_eq!(steam_client.app_name, "Steam");
        assert_eq!(steam_client.game_title, None);

        let steam_web = classify(&proc_facts(
            "steamwebhelper.exe",
            Some(r"C:\Program Files (x86)\Steam\bin\cef\cef.win64\steamwebhelper.exe"),
            Some(
                r#""C:\Program Files (x86)\Steam\bin\cef\cef.win64\steamwebhelper.exe" --type=renderer"#,
            ),
        ));
        assert_eq!(steam_web.role, Role::Plain);
        assert_eq!(steam_web.app_name, "Steam");
        assert_eq!(steam_web.tool, ToolKind::Browser);

        let epic_launcher = classify(&proc_facts(
            "EpicGamesLauncher.exe",
            Some(
                r"C:\Program Files (x86)\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe",
            ),
            None,
        ));
        assert_eq!(epic_launcher.role, Role::Plain);
        assert_eq!(epic_launcher.app_name, "Epic Games");
    }

    // -- Launcher vs System vs Plain --------------------------------------------------------------

    #[test]
    fn launcher_system_and_plain_roles_match_contract_lists() {
        // Kernel pseudo-processes stay shielded with no readable path.
        let exe = "System Idle Process";
        let c = classify(&proc_facts(exe, None, None));
        assert_eq!(c.role, Role::Launcher, "expected Launcher for {exe}");

        // Named launchers require a verified trusted path; unknown paths fail closed.
        for exe in [
            "svchost.exe",
            "services.exe",
            "explorer.exe",
            "wininit.exe",
            "winlogon.exe",
            "conhost.exe",
            "OpenConsole.exe",
            "WindowsTerminal.exe",
            "wt.exe",
            "sihost.exe",
            "RuntimeBroker.exe",
        ] {
            let c = classify(&proc_facts(exe, None, None));
            assert_eq!(
                c.role,
                Role::Plain,
                "unverifiable {exe} must fail closed to Plain"
            );
        }
        // ...and are shielded when the path verifies inside a trusted root.
        for (exe, path) in [
            ("svchost.exe", r"C:\Windows\System32\svchost.exe"),
            ("explorer.exe", r"C:\Windows\explorer.exe"),
            ("conhost.exe", r"C:\Windows\System32\conhost.exe"),
            (
                "WindowsTerminal.exe",
                r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.0\WindowsTerminal.exe",
            ),
        ] {
            let c = classify(&proc_facts(exe, Some(path), None));
            assert_eq!(
                c.role,
                Role::Launcher,
                "expected Launcher for {exe} at {path}"
            );
        }

        // Kernel pseudo-processes stay System with no readable path.
        for exe in ["Memory Compression", "System", "Registry", "Secure System"] {
            let c = classify(&proc_facts(exe, None, None));
            assert_eq!(c.role, Role::System, "expected System for {exe}");
            assert_eq!(c.app_name, "Windows");
        }

        // Named system binaries fail closed when the path is unknown...
        for exe in [
            "dwm.exe",
            "MsMpEng.exe",
            "csrss.exe",
            "audiodg.exe",
            "fontdrvhost.exe",
            "lsass.exe",
            "smss.exe",
            "WmiPrvSE.exe",
            "SearchIndexer.exe",
            "spoolsv.exe",
        ] {
            let c = classify(&proc_facts(exe, None, None));
            assert_eq!(
                c.role,
                Role::Plain,
                "unverifiable {exe} must fail closed to Plain"
            );
        }
        // ...and are shielded when the path verifies inside a trusted root.
        for (exe, path) in [
            ("dwm.exe", r"C:\Windows\System32\dwm.exe"),
            ("csrss.exe", r"C:\Windows\System32\csrss.exe"),
            ("lsass.exe", r"C:\Windows\System32\lsass.exe"),
            (
                "MsMpEng.exe",
                r"C:\ProgramData\Microsoft\Windows Defender\Platform\4.18.0\MsMpEng.exe",
            ),
        ] {
            let c = classify(&proc_facts(exe, Some(path), None));
            assert_eq!(c.role, Role::System, "expected System for {exe} at {path}");
            assert_eq!(c.app_name, "Windows");
        }

        for exe in ["firefox.exe", "pwsh.exe", "cargo.exe", "Discord.exe"] {
            let c = classify(&proc_facts(exe, None, None));
            assert_eq!(c.role, Role::Plain, "expected Plain for {exe}");
        }
    }

    // -- Label extraction -------------------------------------------------------------------------

    #[test]
    fn shell_runtime_and_tool_labels_extract_script_or_subcommand() {
        let pwsh_file = classify(&proc_facts(
            "pwsh.exe",
            Some(r"C:\Users\me\scoop\apps\pwsh\current\pwsh.exe"),
            Some(r#"pwsh.exe -NoProfile -File scripts/diff.ps1 a.dll b.dll"#),
        ));
        assert_eq!(pwsh_file.tool, ToolKind::Shell);
        assert_eq!(pwsh_file.label, "pwsh · diff.ps1");
        assert_eq!(pwsh_file.app_name, "pwsh · diff.ps1");

        let pwsh_cmd_boilerplate = classify(&proc_facts(
            "pwsh.exe",
            None,
            Some(r#"pwsh.exe -Command "$env:TEMP = 'x'; dir""#),
        ));
        assert_eq!(pwsh_cmd_boilerplate.label, "pwsh · -Command");

        let pwsh_cmdlet = classify(&proc_facts(
            "pwsh.exe",
            None,
            Some(r#"pwsh.exe -Command "Get-Content app.log -Wait""#),
        ));
        assert_eq!(pwsh_cmdlet.tool, ToolKind::Watcher);
        assert_eq!(pwsh_cmdlet.label, "pwsh · Get-Content -Wait");

        let py_mod = classify(&proc_facts(
            "python.exe",
            None,
            Some(r#""C:\Python311\python.exe" -I -m http.server 8000"#),
        ));
        assert_eq!(py_mod.tool, ToolKind::Runtime);
        assert_eq!(py_mod.label, "python · http.server");
        assert_eq!(py_mod.app_name, "python · http.server");

        let py_script = classify(&proc_facts(
            "python.exe",
            None,
            Some(r#"python.exe -IB "C:\My Scripts\foo.py" --verbose"#),
        ));
        assert_eq!(py_script.label, "python · foo.py");

        let node_script = classify(&proc_facts(
            "node.exe",
            None,
            Some(
                r#""C:\Program Files\nodejs\node.exe" "\\?\C:\My Workspace\dist\cli.js" --port 3000"#,
            ),
        ));
        assert_eq!(node_script.tool, ToolKind::Runtime);
        assert_eq!(node_script.label, "node · cli.js");

        let uv_run = classify(&proc_facts(
            "uv.exe",
            None,
            Some(r#"uv.exe run -q --offline --no-project python -I -m http.server 8765"#),
        ));
        assert_eq!(uv_run.tool, ToolKind::Runtime);
        assert_eq!(uv_run.label, "uv · http.server");

        let tail = classify(&proc_facts(
            "tail.exe",
            None,
            Some(r#"C:\git\usr\bin\tail.exe -n0 -F /c/Users/me/logs/worker.log"#),
        ));
        assert_eq!(tail.tool, ToolKind::Watcher);
        assert_eq!(tail.label, "tail -F worker.log");
        assert_eq!(tail.app_name, "tail -F worker.log");

        let cargo = classify(&proc_facts(
            "cargo.exe",
            None,
            Some("cargo.exe +nightly build --release"),
        ));
        assert_eq!(cargo.tool, ToolKind::Build);
        assert_eq!(cargo.label, "cargo build");

        let git = classify(&proc_facts(
            "git.exe",
            None,
            Some(r#"git.exe -C "C:\My Repo" status --short"#),
        ));
        assert_eq!(git.tool, ToolKind::Vcs);
        assert_eq!(git.label, "git status");
    }

    #[test]
    fn quoted_paths_with_spaces_nt_prefixes_and_empty_inputs_never_panic() {
        let quoted_spaces = classify(&proc_facts(
            "pwsh.exe",
            Some(r"\\?\C:\Program Files\PowerShell\7\pwsh.exe"),
            Some(
                r#""\\?\C:\Program Files\PowerShell\7\pwsh.exe" -File "\\?\C:\My Folder\with spaces\run job.ps1""#,
            ),
        ));
        assert_eq!(quoted_spaces.label, "pwsh · run job.ps1");

        let empty_cmd = classify(&proc_facts("System", None, Some("")));
        assert_eq!(empty_cmd.role, Role::System);
        assert_eq!(empty_cmd.label, "System");

        let empty_image = classify(&proc_facts("", None, None));
        assert!(!empty_image.label.is_empty());
        assert!(!empty_image.app_name.is_empty());

        // Truncated cmdline with unclosed quote.
        let truncated = classify(&proc_facts(
            "bash.exe",
            None,
            Some(r#"bash.exe -c "source /c/Users/me/.claude/snap.sh && export TMP='C:\Temp"#),
        ));
        assert_eq!(truncated.label, "bash · -c");
    }

    #[test]
    fn label_length_cap_preserves_multibyte_char_boundaries() {
        let script =
            "日本語スクリプト名前がとても長いテストファイル名で四十八文字を超えるケース確認用.ps1";
        let cmd = format!("pwsh.exe -File {script}");
        let c = classify(&proc_facts("pwsh.exe", None, Some(&cmd)));
        assert!(c.label.chars().count() <= MAX_LABEL_CHARS);
        assert!(c.label.ends_with('…'));
        assert!(c.label.starts_with("pwsh · "));
    }

    // -- App name family merging ------------------------------------------------------------------

    #[test]
    fn app_name_merges_known_families_and_keeps_distinct_scripts_separate() {
        assert_eq!(
            classify(&proc_facts("firefox.exe", None, None)).app_name,
            "Firefox"
        );
        assert_eq!(
            classify(&proc_facts("chrome.exe", None, None)).app_name,
            "Chrome"
        );
        assert_eq!(
            classify(&proc_facts("msedge.exe", None, None)).app_name,
            "Edge"
        );
        assert_eq!(
            classify(&proc_facts("msedgewebview2.exe", None, None)).app_name,
            "Edge WebView"
        );
        assert_eq!(
            classify(&proc_facts("WindowsTerminal.exe", None, None)).app_name,
            "Windows Terminal"
        );
        assert_eq!(
            classify(&proc_facts("Code.exe", None, None)).app_name,
            "VS Code"
        );
        assert_eq!(
            classify(&proc_facts("Discord.exe", None, None)).app_name,
            "Discord"
        );

        assert_eq!(
            classify(&proc_facts("steam.exe", None, None)).app_name,
            "Steam"
        );
        assert_eq!(
            classify(&proc_facts("steamwebhelper.exe", None, None)).app_name,
            "Steam"
        );

        for nord in [
            "NordVPN.exe",
            "nordvpn-service.exe",
            "NordUpdateService.exe",
            "nordsec-threatprotection-service.exe",
        ] {
            assert_eq!(classify(&proc_facts(nord, None, None)).app_name, "NordVPN");
        }

        // Unknown app preserves image stem as-is.
        assert_eq!(
            classify(&proc_facts("CustomTool.exe", None, None)).app_name,
            "CustomTool"
        );

        // Two unrelated pwsh scripts get distinct app_names so they never merge.
        let s1 = classify(&proc_facts("pwsh.exe", None, Some("pwsh -File backup.ps1")));
        let s2 = classify(&proc_facts(
            "pwsh.exe",
            None,
            Some("pwsh -File monitor.ps1"),
        ));
        assert_ne!(s1.app_name, s2.app_name);
    }

    #[test]
    fn posix_pipeline_utilities_classify_with_expected_tool_kinds() {
        for exe in [
            "grep.exe",
            "egrep.exe",
            "fgrep.exe",
            "sed.exe",
            "awk.exe",
            "gawk.exe",
            "cut.exe",
            "sort.exe",
            "uniq.exe",
            "wc.exe",
            "tr.exe",
            "head.exe",
            "cat.exe",
            "tee.exe",
            "xargs.exe",
            "less.exe",
            "more.exe",
        ] {
            let c = classify(&proc_facts(exe, None, None));
            assert_eq!(c.role, Role::Plain, "{exe}");
            assert_eq!(c.tool, ToolKind::Search, "expected Search for {exe}");
        }

        // Non-follow `tail` is also a stream filter (`Search`), whereas `tail -F` is `Watcher`.
        let tail_plain = classify(&proc_facts(
            "tail.exe",
            None,
            Some("tail.exe -n 20 app.log"),
        ));
        assert_eq!(tail_plain.tool, ToolKind::Search);

        for exe in ["sleep.exe", "timeout.exe"] {
            let c = classify(&proc_facts(exe, None, None));
            assert_eq!(c.role, Role::Plain, "{exe}");
            assert_eq!(c.tool, ToolKind::Shell, "expected Shell for {exe}");
        }

        let watch = classify(&proc_facts("watch.exe", None, None));
        assert_eq!(watch.role, Role::Plain);
        assert_eq!(watch.tool, ToolKind::Watcher);

        // GUI tools and persistent daemons stay `Other` so they never trigger `Orphan`.
        for exe in ["Everything.exe", "mintty.exe", "ssh-agent.exe", "sshd.exe"] {
            let c = classify(&proc_facts(exe, None, None));
            assert_eq!(c.tool, ToolKind::Other, "expected Other for {exe}");
        }
    }

    #[test]
    fn spoofed_system_or_launcher_image_outside_windows_falls_through_to_plain() {
        for (exe, path) in [
            (
                "svchost.exe",
                r"C:\Users\dev\AppData\Local\Temp\svchost.exe",
            ),
            ("svchost.exe", r"D:\x\windows\svchost.exe"),
            ("svchost.exe", r"D:\Windows\svchost.exe"),
            ("svchost.exe", r"C:\Windows\Temp\svchost.exe"),
            ("svchost.exe", r"C:\Windows\Tasks\svchost.exe"),
            ("svchost.exe", r"C:\Windows\tracing\svchost.exe"),
            ("csrss.exe", r"C:\Users\dev\AppData\Local\Temp\csrss.exe"),
            ("csrss.exe", r"C:\Windows\Temp\csrss.exe"),
            (
                "MsMpEng.exe",
                r"D:\ProgramData\Microsoft\Windows Defender\MsMpEng.exe",
            ),
            ("wt.exe", r"C:\Users\dev\AppData\Roaming\wt.exe"),
            ("WindowsTerminal.exe", r"D:\Tools\WindowsTerminal.exe"),
            ("dllhost.exe", r"C:\Users\dev\Downloads\dllhost.exe"),
            ("explorer.exe", r"D:\tools\explorer.exe"),
            ("System", r"C:\Users\dev\AppData\Local\Temp\System.exe"),
        ] {
            let c = classify(&proc_facts(exe, Some(path), None));
            assert_eq!(
                c.role,
                Role::Plain,
                "spoofed {exe} at {path} must not be shielded"
            );
        }

        // Legitimate Windows paths (including \\?\ extended prefixes) remain protected.
        for path in [
            r"C:\Windows\System32\svchost.exe",
            r"\\?\C:\Windows\System32\svchost.exe",
            r"\SystemRoot\System32\svchost.exe",
        ] {
            let real_svc = classify(&proc_facts(
                "svchost.exe",
                Some(path),
                Some("svchost.exe -k netsvcs -s wuauserv"),
            ));
            assert_eq!(real_svc.role, Role::Launcher, "{path}");
        }

        let real_def = classify(&proc_facts(
            "MsMpEng.exe",
            Some(r"C:\ProgramData\Microsoft\Windows Defender\Platform\4.18.0\MsMpEng.exe"),
            None,
        ));
        assert_eq!(real_def.role, Role::System);
    }

    // -- Pass-through wrappers ---------------------------------------------------------------------

    const GIT_TIMEOUT: &str = r"C:\Users\me\scoop\apps\git\2.56.0.2\usr\bin\timeout.exe";
    const SOLVER_RUN: &str =
        "timeout 5400 D:/sim/target/release/solver.exe relief D:/sim/models/wing.bin 3f9a R";

    #[test]
    fn a_wrapper_is_named_after_the_command_it_runs() {
        let wrapper = classify(&proc_facts(
            "timeout.exe",
            Some(GIT_TIMEOUT),
            Some(SOLVER_RUN),
        ));
        let worker = classify(&proc_facts(
            "solver.exe",
            Some(r"D:\sim\target\release\solver.exe"),
            Some("D:/sim/target/release/solver.exe relief D:/sim/models/wing.bin"),
        ));
        assert_eq!(wrapper.app_name, "solver");
        assert_eq!(
            wrapper.app_name, worker.app_name,
            "groups with a direct launch"
        );
        assert_eq!(wrapper.label, "timeout · solver");
        // Only the names change: the wrapper is still a plain shell helper for orphan detection.
        assert_eq!(wrapper.role, Role::Plain);
        assert_eq!(wrapper.tool, ToolKind::Shell);

        // MSYS emulates exec by starting a second timeout.exe with the same arguments.
        let mut inner = proc_facts("timeout.exe", Some(GIT_TIMEOUT), Some(SOLVER_RUN));
        inner.pid = 36588;
        inner.parent_pid = 33820;
        assert_eq!(classify(&inner), wrapper);
    }

    #[test]
    fn wrapped_commands_are_labelled_as_a_direct_launch_would_be() {
        for (wrapped, direct) in [
            (
                "timeout 60 nice -n 5 env FOO=1 cargo build --release",
                "cargo build --release",
            ),
            (
                "timeout -k 5 1h python3 train.py --epochs 3",
                "python3 train.py --epochs 3",
            ),
            ("timeout 30 bash -c sleep", "bash -c sleep"),
            ("timeout 30 git fetch origin", "git fetch origin"),
            ("timeout 30 tail -F worker.log", "tail -F worker.log"),
        ] {
            let w = classify(&proc_facts(
                "timeout",
                Some("/usr/bin/timeout"),
                Some(wrapped),
            ));
            let program = direct.split(' ').next().unwrap_or_default();
            let d = classify(&proc_facts(program, None, Some(direct)));
            assert_eq!(w.app_name, d.app_name, "{wrapped}");
            assert_eq!(w.label, format!("timeout · {}", d.label), "{wrapped}");
            assert_eq!(w.tool, ToolKind::Shell, "{wrapped}");
        }
        let sudo = classify(&proc_facts(
            "sudo",
            Some("/usr/bin/sudo"),
            Some("sudo -u build -E HOME=/srv cargo build"),
        ));
        assert_eq!(sudo.app_name, "cargo");
        assert_eq!(sudo.label, "sudo · cargo build");
    }

    #[test]
    fn joined_arguments_split_back_into_the_same_arguments() {
        for args in [
            &["tool"][..],
            &["tool", "", "a b", "tab\there", "--flag=x y"],
            &["tool", r#"say "hi""#, r#"""#, r#"\"#, r#"\""#, r#"a\\"b"#],
            &[
                "tool",
                r"C:\Program Files\",
                r"C:\Tools\",
                r"\\server\share",
            ],
            &["tool", "caf\u{e9} \u{1f437}", "no\u{a0}break"],
        ] {
            let line = join_cmdline(args.iter().copied());
            assert_eq!(split_cmdline(&line), args, "{line}");
        }
        // Ordinary arguments read the way they were typed.
        assert_eq!(
            join_cmdline(["cargo", "build", "--jobs=4", "/tmp/x"]),
            "cargo build --jobs=4 /tmp/x"
        );
    }

    #[test]
    fn a_windows_name_means_nothing_on_another_system() {
        for (image, role) in [
            ("registry", Role::System),
            ("system idle process", Role::Launcher),
        ] {
            let mut facts = proc_facts(image, None, None);
            assert_eq!(classify(&facts).role, role, "{image}");
            facts.windows = false;
            let class = classify(&facts);
            assert_eq!((class.role, &*class.app_name), (Role::Plain, image));
        }
    }

    #[test]
    fn a_wrapped_command_keeps_its_quoted_arguments() {
        let run = |image, cmdline| classify(&proc_facts(image, None, Some(cmdline)));
        let direct = run("slack", r#"slack "about --type=renderer""#);
        let wrapped = run("nice", r#"nice slack "about --type=renderer""#);
        assert_eq!(direct.label, "slack");
        assert_eq!(wrapped.label, "nice \u{b7} slack");
        // A label that is read from the whole line again.
        let direct = run("cmd", r#"cmd /c "my tool.exe" quick"#);
        let wrapped = run("nice", r#"nice cmd /c "my tool.exe" quick"#);
        assert_eq!(wrapped.label, format!("nice \u{b7} {}", direct.label));
    }

    #[test]
    fn split_strings_shell_commands_and_joined_linux_values_read_end_to_end() {
        let python = classify(&proc_facts("python3", None, Some("python3 -u train.py")));
        for cmdline in [
            r#"env -S "python3 -u" train.py"#,
            // The same run with the quotes lost reads as separate words.
            "env -S python3 -u train.py",
        ] {
            let c = classify(&proc_facts("env", Some("/usr/bin/env"), Some(cmdline)));
            assert_eq!(c.app_name, python.app_name, "{cmdline}");
            assert_eq!(c.label, format!("env · {}", python.label), "{cmdline}");
        }
        let flock = classify(&proc_facts(
            "flock",
            Some("/usr/bin/flock"),
            Some(r#"flock -n /tmp/build.lock -c "FOO=1 cargo build""#),
        ));
        assert_eq!(flock.app_name, "cargo");
        assert_eq!(flock.label, "flock · cargo build");
        // A value split because its quotes were lost is never mistaken for the command.
        let xvfb = classify(&proc_facts(
            "xvfb-run",
            Some("/usr/bin/xvfb-run"),
            Some("xvfb-run -s -screen 0 1280x1024x24 pytest -q"),
        ));
        assert_eq!(
            (xvfb.label.as_str(), xvfb.app_name.as_str()),
            ("xvfb-run", "xvfb-run")
        );
        // Nor is the tail of a free-text value: `-s "-nolisten tcp"` does not run `tcp`.
        let tcp = classify(&proc_facts(
            "xvfb-run",
            Some("/usr/bin/xvfb-run"),
            Some("xvfb-run -s -nolisten tcp pytest -q"),
        ));
        assert_eq!(
            (tcp.label.as_str(), tcp.app_name.as_str()),
            ("xvfb-run", "xvfb-run")
        );
        // Windows' own timeout.exe reached through another wrapper is the command, not a wrapper.
        let nested = classify(&proc_facts(
            "env.exe",
            Some(r"C:\Users\me\scoop\apps\git\2.56.0.2\usr\bin\env.exe"),
            Some(r"env FOO=1 C:\Windows\System32\timeout.exe 5 solver"),
        ));
        assert_eq!(nested.app_name, "timeout");
        assert_eq!(nested.label, "env · timeout");
    }

    #[test]
    fn wrapper_roles_and_tool_kinds_never_change() {
        for (image, path, cmdline) in [
            ("timeout", "/usr/bin/timeout", "timeout 5 cargo build"),
            ("nice", "/usr/bin/nice", "nice -n 10 cargo build"),
            ("nohup", "/usr/bin/nohup", "nohup cargo build"),
            ("env", "/usr/bin/env", "env FOO=1 cargo build"),
            ("stdbuf", "/usr/bin/stdbuf", "stdbuf -oL cargo build"),
            ("time", "/usr/bin/time", "time -v cargo build"),
            ("ionice", "/usr/bin/ionice", "ionice -c 3 cargo build"),
            ("taskset", "/usr/bin/taskset", "taskset -c 0-3 cargo build"),
            ("chrt", "/usr/bin/chrt", "chrt -f 10 cargo build"),
            ("setsid", "/usr/bin/setsid", "setsid -w cargo build"),
            ("flock", "/usr/bin/flock", "flock /tmp/l cargo build"),
            (
                "caffeinate",
                "/usr/bin/caffeinate",
                "caffeinate -i cargo build",
            ),
            ("xvfb-run", "/usr/bin/xvfb-run", "xvfb-run -a cargo build"),
            ("sudo", "/usr/bin/sudo", "sudo cargo build"),
            ("doas", "/usr/bin/doas", "doas cargo build"),
        ] {
            let wrapped = classify(&proc_facts(image, Some(path), Some(cmdline)));
            let bare = classify(&proc_facts(image, Some(path), Some(image)));
            assert_eq!(wrapped.role, bare.role, "{cmdline}");
            assert_eq!(wrapped.tool, bare.tool, "{cmdline}");
            assert_eq!(wrapped.agent_detail, bare.agent_detail, "{cmdline}");
            assert_eq!(wrapped.game_title, bare.game_title, "{cmdline}");
            assert_eq!(wrapped.app_name, "cargo", "{cmdline}");
            assert_eq!(bare.app_name, image, "{cmdline}");
        }
    }

    #[test]
    fn a_wrapper_script_is_read_past_its_interpreter() {
        // Debian's xvfb-run is a `#!/bin/sh` script: Linux reports the script's name, the shell's
        // executable and a command line that starts with the interpreter.
        let direct = classify(&proc_facts(
            "xvfb-run",
            Some("/usr/bin/xvfb-run"),
            Some("xvfb-run -a pytest -q"),
        ));
        assert_eq!(direct.app_name, "pytest");
        assert_eq!(direct.label, "xvfb-run · pytest");
        let xvfb = |exe: Option<&str>, cmdline: &str| {
            classify(&proc_facts("xvfb-run", exe, Some(cmdline)))
        };
        let dash = Some("/usr/bin/dash");
        let bash = Some("/usr/bin/bash");
        for (exe, cmdline) in [
            // /bin/sh is a link to dash.
            (dash, "/bin/sh /usr/bin/xvfb-run -a pytest -q"),
            // The `#!` line names the executable itself, so the interpreter is already dropped.
            (bash, "/usr/bin/bash /usr/bin/xvfb-run -a pytest -q"),
            // Flags on the `#!` line; `-` ends them; long options may contain any letter.
            (dash, "/bin/sh -e /usr/bin/xvfb-run -a pytest -q"),
            (bash, "/usr/bin/bash -e /usr/bin/xvfb-run -a pytest -q"),
            (dash, "/bin/sh - /usr/bin/xvfb-run -a pytest -q"),
            (dash, "/bin/sh -e -- /usr/bin/xvfb-run -a pytest -q"),
            (bash, "/bin/bash --norc /usr/bin/xvfb-run -a pytest -q"),
            // Another user's process: the executable can't be read.
            (None, "/bin/sh /usr/bin/xvfb-run -a pytest -q"),
        ] {
            assert_eq!(xvfb(exe, cmdline), direct, "{cmdline}");
        }
        for (exe, cmdline) in [
            // The wrapper script runs nothing, in every form.
            (dash, "/bin/sh /usr/bin/xvfb-run -h"),
            (bash, "/usr/bin/bash /usr/bin/xvfb-run -h"),
            (bash, "/usr/bin/bash /usr/bin/xvfb-run"),
            (
                bash,
                "/usr/bin/bash /usr/bin/xvfb-run -s -nolisten tcp pytest",
            ),
            // A shell running a string, stdin or another script is not the wrapper's script.
            (dash, "/bin/sh -ec /usr/bin/xvfb-run -a pytest"),
            (bash, "/usr/bin/bash -c /usr/bin/xvfb-run -a pytest"),
            (dash, "/bin/sh -s /usr/bin/xvfb-run -a pytest"),
            (dash, "/bin/sh - -e /usr/bin/xvfb-run -a pytest"),
            (dash, "/bin/sh -- -e /usr/bin/xvfb-run -a pytest"),
            (dash, "/bin/sh /opt/ci/other.sh -a pytest -q"),
            (None, "/bin/sh"),
        ] {
            let c = xvfb(exe, cmdline);
            assert_eq!(
                (c.label.as_str(), c.app_name.as_str()),
                ("xvfb-run", "xvfb-run"),
                "{cmdline}"
            );
        }
        // A wrapper binary starts its own command line, so a shell it runs is its command, whether
        // or not its executable can be read (a setuid sudo seen by another user).
        for exe in [Some("/usr/bin/sudo"), None] {
            for (cmdline, label) in [
                ("sudo /bin/sh /opt/ci/sudo -u root make", "sudo · sh · sudo"),
                ("sudo sh -c sudo -u build pytest", "sudo · sh · -c"),
            ] {
                let c = classify(&proc_facts("sudo", exe, Some(cmdline)));
                assert_eq!(c.label, label, "{exe:?} {cmdline}");
            }
        }
        // A command line without argv[0] that starts with a shell still belongs to the binary.
        let bare = classify(&proc_facts(
            "sudo",
            Some("/usr/bin/sudo"),
            Some("sh /opt/ci/sudo -u root make"),
        ));
        assert_eq!(bare.label, "sudo · sh · sudo");
    }

    #[test]
    fn wrapper_and_program_names_match_in_any_case() {
        let direct = classify(&proc_facts(
            "Solver.EXE",
            Some(r"D:\sim\Solver.EXE"),
            Some("D:/sim/Solver.EXE relief"),
        ));
        let wrapped = classify(&proc_facts(
            "TIMEOUT.EXE",
            Some(GIT_TIMEOUT),
            Some("TIMEOUT.EXE 60 Nice.exe -n 5 D:/sim/Solver.EXE relief"),
        ));
        assert_eq!(wrapped.app_name, direct.app_name);
        assert_eq!(wrapped.label, format!("TIMEOUT · {}", direct.label));
    }

    #[test]
    fn wrappers_are_followed_four_deep_and_no_further() {
        let four = classify(&proc_facts(
            "timeout",
            Some("/usr/bin/timeout"),
            Some("timeout 9 nice env FOO=1 nohup cargo build"),
        ));
        assert_eq!(four.app_name, "cargo");
        assert_eq!(four.label, "timeout · cargo build");
        // A fifth wrapper is named as the command, and its own arguments are not read.
        let five = classify(&proc_facts(
            "timeout",
            Some("/usr/bin/timeout"),
            Some("timeout 9 nice env FOO=1 nohup setsid cargo build"),
        ));
        assert_eq!(five.app_name, "setsid");
        assert_eq!(five.label, "timeout · setsid");
        assert_eq!((five.role, five.tool), (four.role, four.tool));
    }

    #[test]
    fn windows_own_timeout_and_unparsed_arguments_keep_the_wrapper_name() {
        for (path, cmdline) in [
            (r"C:\Windows\System32\timeout.exe", "timeout /t 10 /nobreak"),
            // Even GNU-shaped arguments are not read for the Windows executable.
            (r"C:\Windows\System32\timeout.exe", "timeout 5 solver"),
            (GIT_TIMEOUT, "timeout /t 10"),
            (GIT_TIMEOUT, "timeout --bogus 5 solver"),
            (GIT_TIMEOUT, "timeout 10 /nobreak"),
            (GIT_TIMEOUT, "timeout 5400"),
            (GIT_TIMEOUT, "timeout"),
        ] {
            let c = classify(&proc_facts("timeout.exe", Some(path), Some(cmdline)));
            assert_eq!(c.label, "timeout", "{cmdline}");
            assert_eq!(c.app_name, "timeout", "{cmdline}");
        }
        let unreadable = classify(&proc_facts("timeout.exe", Some(GIT_TIMEOUT), None));
        assert_eq!(unreadable.app_name, "timeout");
    }
}
