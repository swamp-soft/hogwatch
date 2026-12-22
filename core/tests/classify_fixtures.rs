//! Integration tests running `hogwatch-core` classification and flags over the synthetic
//! Windows process snapshot in `core/tests/fixtures/processes-sample.json`.

use hogwatch_core::{
    AgentKind, FlagCode, FlagInput, OwnerKind, ProcFacts, Role, Severity, Thresholds, ToolKind,
    classify, process_flags, static_process_flags,
};

const FIXTURE_JSON: &str = include_str!("fixtures/processes-sample.json");

#[derive(Debug)]
struct FixtureRow {
    image: String,
    exe_path: Option<String>,
    cmdline: Option<String>,
    session: u32,
}

impl FixtureRow {
    fn as_facts(&self, pid: u32) -> ProcFacts<'_> {
        ProcFacts {
            pid,
            parent_pid: 0,
            image: &self.image,
            exe_path: self.exe_path.as_deref(),
            cmdline: self.cmdline.as_deref(),
            session_id: self.session,
            system_root: None,
            windows: true,
        }
    }
}

#[test]
fn fixture_snapshot_parses_all_rows_and_classifies_without_panicking_or_overflowing_labels() {
    let rows = parse_fixture(FIXTURE_JSON);
    assert_eq!(
        rows.len(),
        68,
        "expected 68 synthetic rows in processes-sample.json"
    );

    let thresholds = Thresholds::default();
    let mut flags = Vec::new();

    for (idx, row) in rows.iter().enumerate() {
        let facts = row.as_facts(1000 + idx as u32);
        let class = classify(&facts);

        assert!(
            !class.label.is_empty(),
            "empty label for row {idx} ({})",
            row.image
        );
        assert!(
            class.label.chars().count() <= 48,
            "label exceeds 48 chars for row {idx} ({}): {:?} ({} chars)",
            row.image,
            class.label,
            class.label.chars().count()
        );
        assert!(
            !class.app_name.is_empty(),
            "empty app_name for row {idx} ({})",
            row.image
        );

        let input = FlagInput {
            facts,
            class: &class,
            owner: match class.role {
                Role::Agent(_) => OwnerKind::Agent,
                Role::Game => OwnerKind::Game,
                Role::System => OwnerKind::System,
                Role::Launcher | Role::Plain => OwnerKind::App,
            },
            owner_alive: true,
            orphaned: false,
            age_secs: 300,
            cpu_cores_now: 0.01,
            cpu_cores_avg_1m: 0.01,
            cpu_cores_avg_10m: 0.01,
            private_bytes: 50 * (1 << 20),
            private_delta_10m: 0,
            gpu_pct: 0.0,
            same_label_count: 1,
            logical_cpus: 32,
            handle_count: 100,
            handle_delta_10m: 0,
            thread_count: 8,
            thread_delta_10m: 0,
            io_delta_10m: None,
            hung_secs: 0,
        };
        flags.clear();
        process_flags(&input, &thresholds, &mut flags);
    }
}

#[test]
fn fixture_known_agents_browsers_launchers_system_and_watchers_classify_accurately() {
    let rows = parse_fixture(FIXTURE_JSON);
    let classified: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(idx, row)| (row, classify(&row.as_facts(1000 + idx as u32))))
        .collect();

    // claude.exe: CLI instances and main Claude Desktop classify as Agent(ClaudeCode);
    // Electron `--type=...` children stay Plain so they roll up under their parent.
    let claude_rows: Vec<_> = classified
        .iter()
        .filter(|(r, _)| r.image.eq_ignore_ascii_case("claude.exe"))
        .collect();
    assert!(!claude_rows.is_empty());
    let claude_agents = claude_rows
        .iter()
        .filter(|(_, c)| c.role == Role::Agent(AgentKind::ClaudeCode))
        .count();
    assert_eq!(
        claude_agents, 3,
        "expected 2 CLI + 1 main Desktop claude.exe"
    );
    for (r, c) in &claude_rows {
        let is_electron_child = r.cmdline.as_deref().is_some_and(|s| s.contains("--type="));
        if is_electron_child {
            assert_eq!(c.role, Role::Plain);
            assert_eq!(c.app_name, "Claude Desktop");
        } else {
            assert_eq!(c.role, Role::Agent(AgentKind::ClaudeCode));
        }
    }

    // agy.exe: all 4 rows -> Antigravity, with conversation ids extracted.
    let agy_rows: Vec<_> = classified
        .iter()
        .filter(|(r, _)| r.image.eq_ignore_ascii_case("agy.exe"))
        .collect();
    assert_eq!(agy_rows.len(), 4);
    for (_, c) in &agy_rows {
        assert_eq!(c.role, Role::Agent(AgentKind::Antigravity));
        assert_eq!(c.app_name, "Antigravity");
    }
    let agy_details: Vec<_> = agy_rows
        .iter()
        .map(|(_, c)| c.agent_detail.as_deref())
        .collect();
    assert!(agy_details.contains(&None));
    assert!(agy_details.contains(&Some("conv 1a2b3c4d")));
    assert!(agy_details.contains(&Some("conv 2b3c4d5e")));
    assert!(agy_details.contains(&Some("conv 3c4d5e6f")));

    // codex.exe: all 5 rows -> Codex, including `-c ... app-server` and `-c ... exec-server`.
    let codex_rows: Vec<_> = classified
        .iter()
        .filter(|(r, _)| r.image.eq_ignore_ascii_case("codex.exe"))
        .collect();
    assert_eq!(codex_rows.len(), 5);
    for (_, c) in &codex_rows {
        assert_eq!(c.role, Role::Agent(AgentKind::Codex));
        assert_eq!(c.app_name, "Codex");
    }
    let codex_details: Vec<_> = codex_rows
        .iter()
        .map(|(_, c)| c.agent_detail.as_deref())
        .collect();
    assert_eq!(
        codex_details
            .iter()
            .filter(|&&d| d == Some("app-server daemon"))
            .count(),
        3
    );
    assert!(codex_details.contains(&Some("exec-server")));
    assert!(codex_details.contains(&None));

    // Vibe desktop main + vibe-app-server -> MistralVibe.
    assert!(classified.iter().any(|(r, c)| {
        r.image.eq_ignore_ascii_case("vibe-app-server.exe")
            && c.role == Role::Agent(AgentKind::MistralVibe)
    }));
    assert!(classified.iter().any(|(r, c)| {
        r.image.eq_ignore_ascii_case("Vibe.exe") && c.role == Role::Agent(AgentKind::MistralVibe)
    }));

    // LocalAI python workers -> LocalModel.
    let localai_count = classified
        .iter()
        .filter(|(r, c)| {
            r.cmdline
                .as_deref()
                .is_some_and(|s| s.contains("localai_workers"))
                && c.role == Role::Agent(AgentKind::LocalModel)
        })
        .count();
    assert_eq!(localai_count, 2);

    // firefox.exe -> Browser, app "Firefox".
    let firefox_rows: Vec<_> = classified
        .iter()
        .filter(|(r, _)| r.image.eq_ignore_ascii_case("firefox.exe"))
        .collect();
    assert_eq!(firefox_rows.len(), 4);
    for (_, c) in firefox_rows {
        assert_eq!(c.role, Role::Plain);
        assert_eq!(c.tool, ToolKind::Browser);
        assert_eq!(c.app_name, "Firefox");
    }

    // Trusted launcher paths stay shielded; an unknown path fails closed and warns.
    let assert_unknown_warning = |row: &FixtureRow| {
        let mut flags = Vec::new();
        static_process_flags(&row.as_facts(1000), &mut flags);
        assert!(
            flags.iter().any(|f| {
                f.code == FlagCode::SuspiciousSpawn
                    && f.severity == Severity::Warn
                    && f.reason == "system image name with unverifiable path"
            }),
            "expected an unknown-path warning for {} at {:?}",
            row.image,
            row.exe_path
        );
    };
    let svchost_rows: Vec<_> = classified
        .iter()
        .filter(|(r, _)| r.image.eq_ignore_ascii_case("svchost.exe"))
        .collect();
    assert_eq!(svchost_rows.len(), 3);
    for (r, c) in svchost_rows {
        let expected = if r.exe_path.is_some() {
            Role::Launcher
        } else {
            assert_unknown_warning(r);
            Role::Plain
        };
        assert_eq!(c.role, expected, "svchost.exe at {:?}", r.exe_path);
    }

    // Trusted system paths and kernel pseudo-processes stay System. Named rows
    // with unknown paths fail closed instead of being silently shielded.
    for sys_name in [
        "dwm.exe",
        "MsMpEng.exe",
        "csrss.exe",
        "Memory Compression",
        "System",
        "Registry",
        "audiodg.exe",
        "fontdrvhost.exe",
        "lsass.exe",
        "smss.exe",
        "WmiPrvSE.exe",
        "SearchIndexer.exe",
    ] {
        let matching: Vec<_> = classified
            .iter()
            .filter(|(r, _)| r.image.eq_ignore_ascii_case(sys_name))
            .collect();
        assert!(!matching.is_empty(), "expected {sys_name} in fixture");
        for (r, c) in matching {
            let pseudo = ["Memory Compression", "System", "Registry"]
                .iter()
                .any(|name| r.image.eq_ignore_ascii_case(name));
            let expected = if pseudo || r.exe_path.is_some() {
                Role::System
            } else {
                assert_unknown_warning(r);
                Role::Plain
            };
            assert_eq!(c.role, expected, "{sys_name} at {:?}", r.exe_path);
        }
    }

    // tail.exe -> Watcher, and worker.log gets exact label `tail -F worker.log`.
    let tail_rows: Vec<_> = classified
        .iter()
        .filter(|(r, _)| r.image.eq_ignore_ascii_case("tail.exe"))
        .collect();
    assert_eq!(tail_rows.len(), 6);
    for (_, c) in &tail_rows {
        assert_eq!(c.role, Role::Plain);
        assert_eq!(c.tool, ToolKind::Watcher);
    }
    assert!(
        tail_rows
            .iter()
            .any(|(_, c)| c.label == "tail -F worker.log")
    );

    // Steam client and webhelper are App ("Steam"), never Game.
    for (r, c) in classified.iter().filter(|(r, _)| {
        r.image.eq_ignore_ascii_case("steam.exe")
            || r.image.eq_ignore_ascii_case("steamwebhelper.exe")
    }) {
        assert_eq!(
            c.role,
            Role::Plain,
            "steam client must not be Game ({})",
            r.image
        );
        assert_eq!(c.app_name, "Steam");
    }

    // Spot-check real script/runtime labels and POSIX pipeline tools from the fixture.
    assert!(
        classified
            .iter()
            .any(|(_, c)| c.label == "pwsh · fixtures.ps1")
    );
    assert!(
        classified
            .iter()
            .any(|(_, c)| c.label == "bash · run-captures.sh")
    );
    assert!(
        classified
            .iter()
            .any(|(_, c)| c.label == "python · http.server")
    );
    assert!(
        classified
            .iter()
            .any(|(_, c)| c.label == "uv · http.server")
    );
    assert!(classified.iter().any(|(_, c)| c.label == "cmd · npx.cmd"));
    assert!(
        classified.iter().any(|(r, c)| {
            r.image.eq_ignore_ascii_case("grep.exe") && c.tool == ToolKind::Search
        })
    );
    assert!(
        classified.iter().any(|(r, c)| {
            r.image.eq_ignore_ascii_case("head.exe") && c.tool == ToolKind::Search
        })
    );
    assert!(
        classified.iter().any(|(r, c)| {
            r.image.eq_ignore_ascii_case("sleep.exe") && c.tool == ToolKind::Shell
        })
    );
}

// -------------------------------------------------------------------------------------------------
// Tiny zero-dependency JSON parser for the fixture array of objects
// -------------------------------------------------------------------------------------------------

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, expected: u8) {
        self.skip_ws();
        let got = self.bytes.get(self.pos).copied();
        assert_eq!(
            got,
            Some(expected),
            "expected {:?} at byte {}, got {:?}",
            expected as char,
            self.pos,
            got.map(|b| b as char)
        );
        self.pos += 1;
    }

    fn parse_string(&mut self) -> String {
        self.expect(b'"');
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return out,
                b'\\' => {
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .expect("valid unicode escape");
                            self.pos += 4;
                            let code = u32::from_str_radix(hex, 16).expect("valid hex");
                            out.push(char::from_u32(code).expect("valid scalar"));
                        }
                        other => panic!("unexpected escape \\{}", other as char),
                    }
                }
                _ => {
                    // Decode UTF-8 directly from the original slice for non-ASCII bytes.
                    if b < 0x80 {
                        out.push(b as char);
                    } else {
                        let start = self.pos - 1;
                        let tail = std::str::from_utf8(&self.bytes[start..])
                            .expect("valid utf-8 in fixture");
                        let ch = tail.chars().next().expect("non-empty utf-8 char");
                        out.push(ch);
                        self.pos = start + ch.len_utf8();
                    }
                }
            }
        }
        panic!("unterminated JSON string");
    }

    fn parse_opt_string(&mut self) -> Option<String> {
        if self.peek() == Some(b'n') {
            assert_eq!(&self.bytes[self.pos..self.pos + 4], b"null");
            self.pos += 4;
            None
        } else {
            Some(self.parse_string())
        }
    }

    fn parse_u32(&mut self) -> u32 {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).expect("digits");
        s.parse::<u32>().expect("valid u32")
    }

    fn parse_row(&mut self) -> FixtureRow {
        self.expect(b'{');
        let mut image = None;
        let mut exe_path = None;
        let mut cmdline = None;
        let mut session = None;

        loop {
            if self.peek() == Some(b'}') {
                self.pos += 1;
                break;
            }
            let key = self.parse_string();
            self.expect(b':');
            match key.as_str() {
                "image" => image = Some(self.parse_string()),
                "exe_path" => exe_path = self.parse_opt_string(),
                "cmdline" => cmdline = self.parse_opt_string(),
                "session" => session = Some(self.parse_u32()),
                other => panic!("unexpected fixture field: {other}"),
            }
            if self.peek() == Some(b',') {
                self.pos += 1;
            }
        }

        FixtureRow {
            image: image.expect("missing image"),
            exe_path,
            cmdline,
            session: session.expect("missing session"),
        }
    }
}

fn parse_fixture(src: &str) -> Vec<FixtureRow> {
    let mut p = Parser::new(src);
    p.expect(b'[');
    let mut rows = Vec::new();
    loop {
        if p.peek() == Some(b']') {
            break;
        }
        rows.push(p.parse_row());
        if p.peek() == Some(b',') {
            p.pos += 1;
        }
    }
    p.expect(b']');
    assert!(
        p.peek().is_none(),
        "unexpected trailing bytes in fixture JSON"
    );
    rows
}
