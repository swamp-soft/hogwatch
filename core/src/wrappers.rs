//! Pass-through command wrappers (`timeout`, `nice`, `env`, `sudo`, …), for naming only.
//!
//! A wrapper runs another command and adds nothing of its own to what the user is doing, so a
//! process tree started as `timeout 3600 ffmpeg -i in.mkv out.mp4` should be named after `ffmpeg`,
//! not after `timeout`. [`wrapped_argv`] parses a wrapper's own argument list with that tool's real
//! option grammar and returns the command it runs.
//!
//! The parser never guesses: an unknown option, a missing operand, an invalid duration or priority,
//! or a mode that runs no command (`sudo -l`, `nice` alone, `ionice -p PID`) returns `None`, and
//! the caller keeps the wrapper's own name. Every grammar stops at the first non-option argument,
//! as the real tools do (`getopt` with a leading `+`, or BSD `getopt`).
//!
//! These rules only rename. Roles, kill shielding, orphan and watcher detection and PID checks are
//! decided elsewhere from the wrapper process itself and never read this module.

/// One wrapper's command-line grammar.
struct Grammar {
    /// Image stems this grammar applies to, matched ASCII case-insensitively.
    names: &'static [&'static str],
    /// Short options that take no value. Several may share one `-` (`-dims`).
    short_flags: &'static str,
    /// Short options that take a value, attached (`-n5`) or as the next argument (`-n 5`).
    short_values: &'static str,
    /// Short options that mean no command runs (help, version, PID or list modes).
    short_stops: &'static str,
    /// Long options that take no value.
    long_flags: &'static [&'static str],
    /// Long options that take a value, as `--name=value` or `--name value`.
    long_values: &'static [&'static str],
    /// Long options whose value can only be attached (`--name[=value]`).
    long_optional: &'static [&'static str],
    /// Long options that mean no command runs.
    long_stops: &'static [&'static str],
    /// Value options, short and long, whose value is free text that often holds spaces
    /// (`time -f "%e s"`). A process can report its arguments as one string without quotes, so where
    /// such a value ends can't always be known, and using one keeps the wrapper's own name.
    short_text: &'static str,
    long_text: &'static [&'static str],
    /// Operands between the options and the command, each validated.
    operands: &'static [Operand],
    /// Arguments containing `=` before the command are environment assignments (`env`, `sudo`).
    assignments: bool,
    /// A bare `-N` is an option (`nice -10`).
    numeric_short: bool,
    /// Every option value is a signed integer (`nice -n 5`).
    numeric_values: bool,
}

/// A positional operand that precedes the wrapped command.
#[derive(Clone, Copy)]
enum Operand {
    /// GNU `timeout` duration: a non-negative decimal with an optional `s`, `m`, `h` or `d` suffix.
    Duration,
    /// An unsigned decimal integer (`chrt` priority).
    Integer,
    /// Any argument that isn't empty and isn't an option (`taskset` mask, `flock` file).
    Word,
}

const NO_NAMES: &[&str] = &[];

const fn grammar(names: &'static [&'static str]) -> Grammar {
    Grammar {
        names,
        short_flags: "",
        short_values: "",
        short_stops: "",
        long_flags: NO_NAMES,
        long_values: NO_NAMES,
        long_optional: NO_NAMES,
        long_stops: NO_NAMES,
        short_text: "",
        long_text: NO_NAMES,
        operands: &[],
        assignments: false,
        numeric_short: false,
        numeric_values: false,
    }
}

const HELP_VERSION: &[&str] = &["help", "version"];

/// Every wrapper Hogwatch looks through. Grammars follow GNU coreutils, util-linux, sudo, OpenBSD
/// doas, macOS `caffeinate` and Debian's `xvfb-run`.
const GRAMMARS: &[Grammar] = &[
    // timeout [-s SIG] [-k DUR] [--preserve-status] [--foreground] [-v] DURATION CMD…
    Grammar {
        short_flags: "v",
        short_values: "sk",
        long_flags: &["preserve-status", "foreground", "verbose"],
        long_values: &["signal", "kill-after"],
        long_stops: HELP_VERSION,
        operands: &[Operand::Duration],
        ..grammar(&["timeout"])
    },
    // nice [-n N | -N | --adjustment=N] CMD…
    Grammar {
        short_values: "n",
        long_values: &["adjustment"],
        long_stops: HELP_VERSION,
        numeric_short: true,
        numeric_values: true,
        ..grammar(&["nice"])
    },
    // nohup CMD…
    Grammar {
        long_stops: HELP_VERSION,
        ..grammar(&["nohup"])
    },
    // env [-i] [-v] [-u NAME] [-C DIR] [-a ARG0] [-S STRING] [NAME=VALUE…] CMD…
    // macOS adds -P ALTPATH and -L/-U USER. `-0` prints the environment and runs nothing.
    Grammar {
        short_flags: "iv",
        short_values: "uCSaPLU",
        short_stops: "0",
        long_flags: &["ignore-environment", "debug"],
        long_values: &["unset", "chdir", "split-string", "argv0"],
        long_optional: &["default-signal", "ignore-signal", "block-signal"],
        long_stops: &["null", "list-signal-handling", "help", "version"],
        assignments: true,
        ..grammar(&["env"])
    },
    // stdbuf [-i MODE] [-o MODE] [-e MODE] CMD…
    Grammar {
        short_values: "ioe",
        long_values: &["input", "output", "error"],
        long_stops: HELP_VERSION,
        ..grammar(&["stdbuf"])
    },
    // GNU time [-p] [-v] [-a] [-q] [-o FILE] [-f FMT] CMD…   (macOS adds -l and -h)
    Grammar {
        short_flags: "pvaqlh",
        short_values: "of",
        short_stops: "V",
        long_flags: &["portability", "verbose", "append", "quiet"],
        long_values: &["output", "format"],
        long_stops: HELP_VERSION,
        short_text: "f",
        long_text: &["format"],
        ..grammar(&["time"])
    },
    // ionice [-c CLASS] [-n LEVEL] [-t] CMD…   (`-p`, `-P`, `-u` act on running processes)
    Grammar {
        short_flags: "t",
        short_values: "cn",
        short_stops: "pPuVh",
        long_flags: &["ignore"],
        long_values: &["class", "classdata"],
        long_stops: &["pid", "pgid", "uid", "help", "version"],
        ..grammar(&["ionice"])
    },
    // taskset [-a] [-c] MASK CMD…   (`-p` acts on a running process)
    Grammar {
        short_flags: "ac",
        short_stops: "pVh",
        long_flags: &["all-tasks", "cpu-list"],
        long_stops: &["pid", "help", "version"],
        operands: &[Operand::Word],
        ..grammar(&["taskset"])
    },
    // chrt [policy and flags] [-T NS] [-P NS] [-D NS] PRIORITY CMD…   (`-p`, `-m` run nothing)
    Grammar {
        short_flags: "abdefiorRv",
        short_values: "TPD",
        short_stops: "pmhV",
        long_flags: &[
            "all-tasks",
            "batch",
            "deadline",
            "ext",
            "fifo",
            "idle",
            "other",
            "rr",
            "reset-on-fork",
            "verbose",
        ],
        long_values: &["sched-runtime", "sched-period", "sched-deadline"],
        long_stops: &["pid", "max", "help", "version"],
        operands: &[Operand::Integer],
        ..grammar(&["chrt"])
    },
    // setsid [-c] [-f] [-w] CMD…
    Grammar {
        short_flags: "cfw",
        short_stops: "hV",
        long_flags: &["ctty", "fork", "wait"],
        long_stops: HELP_VERSION,
        ..grammar(&["setsid"])
    },
    // flock [options] FILE CMD…   or   flock [options] FILE -c COMMAND   (`flock FD` runs nothing)
    Grammar {
        short_flags: "sxenouF",
        short_values: "wE",
        short_stops: "hV",
        long_flags: &[
            "shared",
            "exclusive",
            "unlock",
            "nonblock",
            "nb",
            "close",
            "no-fork",
            "verbose",
        ],
        long_values: &["wait", "timeout", "conflict-exit-code"],
        long_stops: HELP_VERSION,
        operands: &[Operand::Word],
        ..grammar(&["flock"])
    },
    // caffeinate [-dimsu] [-t SECONDS] [-w PID] CMD…   (no command: assert until killed)
    Grammar {
        short_flags: "dimsu",
        short_values: "tw",
        ..grammar(&["caffeinate"])
    },
    // xvfb-run [-a] [-d] [-l] [-e FILE] [-f FILE] [-n NUM] [-p PROTO] [-s ARGS] [-w DELAY] CMD…
    Grammar {
        short_flags: "adl",
        short_values: "efnpsw",
        short_stops: "h",
        long_flags: &["auto-servernum", "auto-display", "listen-tcp"],
        long_values: &[
            "error-file",
            "auth-file",
            "server-num",
            "xauth-protocol",
            "server-args",
            "wait",
        ],
        long_stops: &["help"],
        short_text: "s",
        long_text: &["server-args"],
        ..grammar(&["xvfb-run"])
    },
    // sudo [flags] [-u USER] [-g GROUP] [-D DIR] … [NAME=VALUE…] CMD…
    // `-e`, `-l`, `-v`, `-V`, `-K`, `-U`, `-h` edit, list, validate or print and run no command.
    Grammar {
        short_flags: "ABbEHiknNPSs",
        short_values: "CDgpRrTtu",
        short_stops: "ehKlUVv",
        long_flags: &[
            "askpass",
            "bell",
            "background",
            "set-home",
            "login",
            "reset-timestamp",
            "no-update",
            "non-interactive",
            "preserve-groups",
            "stdin",
            "shell",
        ],
        long_values: &[
            "close-from",
            "chdir",
            "group",
            "prompt",
            "chroot",
            "role",
            "command-timeout",
            "type",
            "user",
        ],
        long_optional: &["preserve-env"],
        long_stops: &[
            "edit",
            "help",
            "remove-timestamp",
            "list",
            "other-user",
            "version",
            "validate",
            "host",
        ],
        short_text: "p",
        long_text: &["prompt"],
        assignments: true,
        ..grammar(&["sudo"])
    },
    // doas [-n] [-a STYLE] [-u USER] CMD…   (`-s` runs a shell and takes no command; `-C` checks a
    // config file; `-L` clears persistence)
    Grammar {
        short_flags: "n",
        short_values: "ua",
        short_stops: "CLs",
        ..grammar(&["doas"])
    },
];

/// How many `env -S` strings one argument list may splice in.
const MAX_SPLITS: usize = 4;

/// The command a wrapper invocation runs: its argument vector, beginning with the program.
///
/// `args` are the wrapper's own arguments without its program name. Returns `None` when `stem`
/// isn't a known wrapper or the arguments don't parse as a wrapper running a command.
pub(crate) fn wrapped_argv(stem: &str, args: &[String]) -> Option<Vec<String>> {
    let g = find(stem)?;
    let mut rest = parse_options(g, args)?;
    for operand in g.operands {
        if !rest.first().is_some_and(|a| operand.accepts(a)) {
            return None;
        }
        rest.remove(0);
    }
    let mut assignment: fn(&str) -> bool = if g.assignments {
        is_env_assignment
    } else {
        |_| false
    };
    if g.names.contains(&"flock")
        && rest
            .first()
            .is_some_and(|a| matches!(a.as_str(), "-c" | "--command"))
    {
        // `flock FILE -c 'cmd args'` hands exactly one string to `sh -c`. Read it only when it is
        // plain words; anything a shell would interpret keeps the wrapper's own name.
        let [_, command] = rest.as_slice() else {
            return None;
        };
        rest = split_simple(command)?;
        assignment = is_shell_assignment;
    }
    let skip = rest.iter().take_while(|a| assignment(a)).count();
    rest.drain(..skip);
    rest.first()
        .is_some_and(|cmd| is_program(cmd))
        .then_some(rest)
}

/// Whether `stem` names a wrapper Hogwatch reads.
pub(crate) fn is_wrapper(stem: &str) -> bool {
    find(stem).is_some()
}

fn find(stem: &str) -> Option<&'static Grammar> {
    GRAMMARS
        .iter()
        .find(|g| g.names.iter().any(|n| n.eq_ignore_ascii_case(stem)))
}

/// Walk the leading options and return the arguments after them. Stops at `--` or at the first
/// argument that isn't an option. An `env -S STRING` is replaced by the string's words, which are
/// then read as arguments themselves, as GNU `env` does.
fn parse_options(g: &Grammar, args: &[String]) -> Option<Vec<String>> {
    let is_env = g.names.contains(&"env");
    let mut argv = args.to_vec();
    let mut i = 0;
    let mut splits = 0usize;
    while let Some(a) = argv.get(i) {
        if a == "--" {
            i += 1;
            break;
        }
        // `env -` is the historical spelling of `env -i`.
        if a == "-" && is_env {
            i += 1;
            continue;
        }
        if a.len() < 2 || !a.starts_with('-') {
            break;
        }
        let (consumed, split) = read_option(g, &argv, i)?;
        match split {
            Some(text) if is_env => {
                splits += 1;
                if splits > MAX_SPLITS {
                    return None;
                }
                let words = split_simple(&text)?;
                argv.splice(i..i + consumed, words);
            }
            _ => i += consumed,
        }
    }
    argv.drain(..i);
    Some(argv)
}

/// Read the option at `argv[i]`: how many arguments it uses, and the text of an `env -S` string.
/// `None` for an unknown option, a missing or invalid value, or an option that runs no command.
fn read_option(g: &Grammar, argv: &[String], i: usize) -> Option<(usize, Option<String>)> {
    let a = argv.get(i)?;
    let value_ok = |v: &str| !g.numeric_values || is_signed_integer(v);
    if let Some(long) = a.strip_prefix("--") {
        let (name, attached) = match long.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (long, None),
        };
        return match (long_option(g, name)?, attached) {
            (Long::Stop, _) | (Long::Flag, Some(_)) => None,
            (Long::Flag, None) | (Long::Optional, _) => Some((1, None)),
            (Long::Value(canonical), _) if g.long_text.contains(&canonical) => None,
            (Long::Value(canonical), attached) => {
                let (used, value) = match attached {
                    Some(v) => (1, v),
                    None => (2, argv.get(i + 1)?.as_str()),
                };
                if !value_ok(value) {
                    return None;
                }
                let split = (canonical == "split-string").then(|| value.to_string());
                Some((used, split))
            }
        };
    }
    let cluster = a.get(1..)?;
    if g.numeric_short && cluster.bytes().all(|b| b.is_ascii_digit()) {
        return Some((1, None));
    }
    for (at, c) in cluster.char_indices() {
        if g.short_stops.contains(c) {
            return None;
        }
        if g.short_flags.contains(c) {
            continue;
        }
        if !g.short_values.contains(c) || g.short_text.contains(c) {
            return None;
        }
        let attached = &cluster[at + c.len_utf8()..];
        let (used, value) = if attached.is_empty() {
            (2, argv.get(i + 1)?.as_str())
        } else {
            (1, attached)
        };
        if !value_ok(value) {
            return None;
        }
        return Some((used, (c == 'S').then(|| value.to_string())));
    }
    Some((1, None))
}

/// What a long option does, once its name is resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Long {
    Flag,
    /// Takes a value; carries the full option name.
    Value(&'static str),
    Optional,
    Stop,
}

/// Resolve a long option name the way `getopt_long` does: an exact name, or else a prefix of
/// exactly one name (`--sig` for `--signal`). `None` when unknown or ambiguous.
fn long_option(g: &Grammar, name: &str) -> Option<Long> {
    let all = g
        .long_flags
        .iter()
        .map(|&n| (n, Long::Flag))
        .chain(g.long_values.iter().map(|&n| (n, Long::Value(n))))
        .chain(g.long_optional.iter().map(|&n| (n, Long::Optional)))
        .chain(g.long_stops.iter().map(|&n| (n, Long::Stop)));
    let mut prefixed = None;
    let mut matches = 0usize;
    for (full, kind) in all {
        if full == name {
            return Some(kind);
        }
        if !name.is_empty() && full.starts_with(name) {
            matches += 1;
            prefixed = Some(kind);
        }
    }
    if matches == 1 { prefixed } else { None }
}

impl Operand {
    fn accepts(self, arg: &str) -> bool {
        match self {
            Operand::Duration => is_duration(arg),
            Operand::Integer => !arg.is_empty() && arg.bytes().all(|b| b.is_ascii_digit()),
            Operand::Word => !arg.is_empty() && !arg.starts_with('-'),
        }
    }
}

/// A GNU `timeout` duration: `5`, `0.5`, `.5`, `90s`, `10m`, `2h`, `1d`.
///
/// Windows' own `timeout /t 10` fails here, so its arguments are never read as a command.
fn is_duration(arg: &str) -> bool {
    let number = arg.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(arg);
    let mut digits = 0usize;
    let mut dots = 0usize;
    for b in number.bytes() {
        match b {
            b'0'..=b'9' => digits += 1,
            b'.' => dots += 1,
            _ => return false,
        }
    }
    digits > 0 && dots <= 1
}

/// A signed decimal integer: `5`, `-5`, `+5`.
fn is_signed_integer(s: &str) -> bool {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// GNU `env` and `sudo` read every argument containing `=` before the command as an assignment.
fn is_env_assignment(arg: &str) -> bool {
    arg.contains('=')
}

/// A shell assignment prefix (`FOO=1 cmd`): `=` after a POSIX variable name.
fn is_shell_assignment(arg: &str) -> bool {
    let Some((name, _)) = arg.split_once('=') else {
        return false;
    };
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic())
        && bytes.all(|b| b == b'_' || b.is_ascii_alphanumeric())
}

/// A token that can name a program. Rejects options, Windows switches (`/nobreak`), numbers,
/// directories (`.`, `../`, `/tmp/`) and tokens starting with other punctuation.
///
/// A process can report its arguments as one string without quotes, so a value containing spaces
/// splits into words.
/// This rejects the split words that can't be programs (`-s "-screen 0 …"` leaves `0`); a word that
/// could be one (a path value `-o "run log.txt"` leaves `log.txt`) can't be told apart here.
fn is_program(tok: &str) -> bool {
    let Some(first) = tok.chars().next() else {
        return false;
    };
    if tok.chars().all(|c| matches!(c, '.' | '~' | '/' | '\\')) || tok.ends_with(['/', '\\']) {
        return false;
    }
    if let Some(rest) = tok.strip_prefix('/')
        && !rest.contains('/')
    {
        return false;
    }
    if tok.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return false;
    }
    first.is_alphanumeric() || matches!(first, '.' | '_' | '~' | '/' | '\\')
}

/// Words of a command string that contains nothing a shell would interpret: no quotes, escapes,
/// expansions, redirections, pipes, separators, globs or grouping. `None` otherwise, or when empty.
fn split_simple(s: &str) -> Option<Vec<String>> {
    const SHELL: &[char] = &[
        '\'', '"', '\\', '`', '$', '|', '&', ';', '<', '>', '(', ')', '{', '}', '*', '?', '[', ']',
        '~', '#', '!', '\n', '\r',
    ];
    if s.contains(SHELL) {
        return None;
    }
    let words: Vec<String> = s.split_whitespace().map(str::to_string).collect();
    (!words.is_empty()).then_some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_string).collect()
    }

    fn wrapped(stem: &str, args: &str) -> Option<String> {
        wrapped_argv(stem, &argv(args)).map(|v| v.join(" "))
    }

    #[test]
    fn timeout_reads_every_option_form_and_needs_a_duration() {
        let cmd = "solver relief model.bin";
        for args in [
            "5400 solver relief model.bin",
            "-v 90s solver relief model.bin",
            "-s KILL 10m solver relief model.bin",
            "-sTERM -k5 2h solver relief model.bin",
            "--signal=INT --kill-after=30 1.5d solver relief model.bin",
            "--signal INT --kill-after 30 .5 solver relief model.bin",
            "--preserve-status --foreground -- 0 solver relief model.bin",
        ] {
            assert_eq!(wrapped("timeout", args).as_deref(), Some(cmd), "{args}");
        }
        assert_eq!(wrapped("TIMEOUT", "5 solver").as_deref(), Some("solver"));
        for args in [
            "",
            "5400",
            "abc solver",
            "1.2.3 solver",
            "5x solver",
            "-s",
            "--help",
            "--version",
            "--bogus 5 solver",
            "-q 5 solver",
            "5 -v",
        ] {
            assert_eq!(wrapped("timeout", args), None, "{args}");
        }
    }

    #[test]
    fn long_options_may_be_abbreviated_when_unambiguous() {
        assert_eq!(
            wrapped("timeout", "--sig=KILL --kill=5 --pres 1m cargo build").as_deref(),
            Some("cargo build")
        );
        assert_eq!(
            wrapped("sudo", "--us build --preserve-e cargo build").as_deref(),
            Some("cargo build")
        );
        // `--n` could be --nonblock, --nb or --no-fork; `--pre` --preserve-env or -groups.
        assert_eq!(wrapped("flock", "--n /tmp/l cargo build"), None);
        assert_eq!(wrapped("sudo", "--pre cargo build"), None);
        // A prefix of a run-nothing option still runs nothing.
        assert_eq!(wrapped("sudo", "--li"), None);
        assert_eq!(
            wrapped("timeout", "--verb=x 5 cargo"),
            None,
            "flags take no value"
        );
    }

    #[test]
    fn windows_timeout_pause_is_never_a_wrapper() {
        for args in [
            "/t 10",
            "/t 10 /nobreak",
            "/T 5",
            "/nobreak /t 10",
            "10 /nobreak",
            "-1",
        ] {
            assert_eq!(wrapped("timeout", args), None, "{args}");
        }
    }

    #[test]
    fn nice_nohup_stdbuf_setsid_and_caffeinate_unwrap() {
        for (stem, args) in [
            ("nice", "python3 train.py"),
            ("nice", "-n 10 python3 train.py"),
            ("nice", "-n10 python3 train.py"),
            ("nice", "-10 python3 train.py"),
            ("nice", "-n -5 python3 train.py"),
            ("nice", "--adjustment=5 python3 train.py"),
            ("nice", "--adjustment 5 python3 train.py"),
            ("nohup", "python3 train.py"),
            ("nohup", "-- python3 train.py"),
            ("stdbuf", "-oL -e0 python3 train.py"),
            ("stdbuf", "-i 0 --output=L python3 train.py"),
            ("setsid", "-w -f python3 train.py"),
            ("setsid", "--wait python3 train.py"),
            ("caffeinate", "-dims python3 train.py"),
            ("caffeinate", "-i -t 3600 -w 42 python3 train.py"),
        ] {
            assert_eq!(
                wrapped(stem, args).as_deref(),
                Some("python3 train.py"),
                "{stem} {args}"
            );
        }
        for (stem, args) in [
            ("nice", ""),
            ("nice", "-n"),
            ("nice", "-n python3 train.py"),
            ("nice", "--adjustment=x python3"),
            ("nohup", ""),
            ("nohup", "--help"),
            ("stdbuf", "-z python3"),
            ("setsid", "-h"),
            ("caffeinate", ""),
            ("caffeinate", "-t 60"),
        ] {
            assert_eq!(wrapped(stem, args), None, "{stem} {args}");
        }
    }

    #[test]
    fn env_skips_assignments_and_splices_split_strings_in_place() {
        for args in [
            "make all",
            "FOO=1 BAR_2=x make all",
            "foo-bar=1 =x 1A=y make all",
            "-i PATH=/bin make all",
            "- make all",
            "-u HOME -C /src make all",
            "--unset=HOME --chdir /src --ignore-environment make all",
            "--default-signal --block-signal=INT make all",
            "-a argv0 -P /opt/bin make all",
        ] {
            assert_eq!(wrapped("env", args).as_deref(), Some("make all"), "{args}");
        }
        let env = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            wrapped_argv("env", &args).map(|v| v.join(" "))
        };
        // The split words replace `-S STRING` and are read as env's own arguments: options,
        // assignments, then the command, whose options are its own.
        for (args, want) in [
            (&["-S", "python3 -u", "train.py"][..], "python3 -u train.py"),
            (
                &["-S", "python3", "-S", "script.py"],
                "python3 -S script.py",
            ),
            (
                &["-S", "python3", "-m", "http.server"],
                "python3 -m http.server",
            ),
            (
                &["--split-string=make", "-C", "/src", "all"],
                "make -C /src all",
            ),
            (&["--split-string=make", "-j4"], "make -j4"),
            (&["-S", "-i FOO=1 make all"], "make all"),
            (&["-iS", "FOO=1 make", "all"], "make all"),
        ] {
            assert_eq!(env(args).as_deref(), Some(want), "{args:?}");
        }
        for args in [
            &["-S", "FOO=1", "-u", "BAR", "make"][..],
            &["-S", "make \"all\""],
            &["-S", ""],
            &["-S", "-S -S -S -S -S x"],
            &["-S"],
        ] {
            assert_eq!(env(args), None, "{args:?}");
        }
        for args in ["", "FOO=1", "-0", "--null make", "-x make", "-u"] {
            assert_eq!(wrapped("env", args), None, "{args}");
        }
        assert!(is_env_assignment("=x") && is_env_assignment("foo-bar=1"));
        assert!(!is_shell_assignment("=x") && !is_shell_assignment("1A=x"));
        assert!(is_shell_assignment("_a1="));
    }

    #[test]
    fn time_ionice_taskset_and_chrt_unwrap_and_refuse_pid_modes() {
        for (stem, args) in [
            ("time", "-v cargo build"),
            ("time", "-p -o stats.txt cargo build"),
            ("time", "--output=stats.txt -a --quiet cargo build"),
            ("time", "-lh cargo build"),
            ("ionice", "-c 3 cargo build"),
            ("ionice", "-c2 -n7 -t cargo build"),
            ("ionice", "--class 3 cargo build"),
            ("taskset", "0x3 cargo build"),
            ("taskset", "-c 0-3 cargo build"),
            ("taskset", "-ac 0,2 cargo build"),
            ("chrt", "-f 10 cargo build"),
            ("chrt", "--rr -R 20 cargo build"),
            ("chrt", "-d -T 5000 -P 10000 -D 10000 0 cargo build"),
        ] {
            assert_eq!(
                wrapped(stem, args).as_deref(),
                Some("cargo build"),
                "{stem} {args}"
            );
        }
        for (stem, args) in [
            ("time", "-V"),
            ("ionice", "-p 42"),
            ("ionice", "-c 3 -p 42"),
            ("taskset", "-p 0x3 42"),
            ("taskset", "0x3"),
            ("chrt", "-p 42"),
            ("chrt", "-m"),
            ("chrt", "-f high cargo"),
            ("chrt", "-- -5 cargo"),
        ] {
            assert_eq!(wrapped(stem, args), None, "{stem} {args}");
        }
    }

    #[test]
    fn flock_reads_the_command_or_a_plain_command_string() {
        assert_eq!(
            wrapped("flock", "/tmp/lock rsync -a src dst").as_deref(),
            Some("rsync -a src dst")
        );
        assert_eq!(
            wrapped("flock", "-n -w 10 /tmp/lock rsync -a src dst").as_deref(),
            Some("rsync -a src dst")
        );
        assert_eq!(
            wrapped_argv(
                "flock",
                &[
                    "-x".into(),
                    "/tmp/lock".into(),
                    "-c".into(),
                    "rsync -a src dst".into()
                ]
            ),
            Some(argv("rsync -a src dst"))
        );
        let with_c = |cmd: &str, extra: &[&str]| {
            let mut args = vec!["/tmp/lock".to_string(), "-c".to_string(), cmd.to_string()];
            args.extend(extra.iter().map(|a| a.to_string()));
            wrapped_argv("flock", &args).map(|v| v.join(" "))
        };
        // `sh -c` reads leading POSIX assignments; `foo-bar=1` is a command name to the shell.
        assert_eq!(with_c("FOO=1 rsync a b", &[]).as_deref(), Some("rsync a b"));
        assert_eq!(
            with_c("foo-bar=1 rsync", &[]).as_deref(),
            Some("foo-bar=1 rsync")
        );
        for (cmd, extra) in [
            ("rsync a && echo done", &[][..]),
            ("echo $HOME", &[]),
            ("cat < in", &[]),
            ("  ", &[]),
            ("-x foo", &[]),
            ("FOO=1", &[]),
            // util-linux refuses anything after the -c string.
            ("rsync", &["-a", "src", "dst"]),
        ] {
            assert_eq!(with_c(cmd, extra), None, "{cmd} {extra:?}");
        }
        // `flock FD` locks an inherited descriptor and runs nothing.
        assert_eq!(wrapped("flock", "9"), None);
        assert_eq!(wrapped("flock", "-c rsync /tmp/lock"), None);
    }

    #[test]
    fn xvfb_run_sudo_and_doas_unwrap() {
        for (stem, args) in [
            ("xvfb-run", "-a pytest -q"),
            ("xvfb-run", "-a -n 99 -e /tmp/xvfb.err pytest -q"),
            (
                "xvfb-run",
                "--auto-servernum --error-file=/tmp/xvfb.err pytest -q",
            ),
            ("sudo", "pytest -q"),
            ("sudo", "-u build -E pytest -q"),
            ("sudo", "-iu build pytest -q"),
            ("sudo", "--user=build --preserve-env=PATH HOME=/x pytest -q"),
            ("sudo", "-D /src -- pytest -q"),
            ("doas", "-u build pytest -q"),
            ("doas", "-n pytest -q"),
            ("doas", "-a bsdauth -u build pytest -q"),
        ] {
            assert_eq!(
                wrapped(stem, args).as_deref(),
                Some("pytest -q"),
                "{stem} {args}"
            );
        }
        for (stem, args) in [
            ("sudo", "-l"),
            ("sudo", "-v"),
            ("sudo", "-e /etc/hosts"),
            ("sudo", "-k"),
            ("sudo", "-i"),
            ("sudo", "-s"),
            ("sudo", "-U bob -l"),
            ("sudo", "--list"),
            ("sudo", "-u"),
            ("doas", "-s"),
            ("doas", "-s pytest -q"),
            ("doas", "-C /etc/doas.conf"),
            ("doas", "-L"),
            ("xvfb-run", "-h"),
            // Linux joins argv with spaces: `-s "-screen 0 1280x1024x24"` arrives split.
            ("xvfb-run", "-s -screen 0 1280x1024x24 pytest -q"),
            ("time", "-f %e %M cargo build"),
        ] {
            assert_eq!(wrapped(stem, args), None, "{stem} {args}");
        }
    }

    #[test]
    fn free_text_values_keep_the_wrapper_name() {
        // Each value is one argument here, as Windows and macOS report it, and the result is the
        // same: on Linux the same runs arrive space-joined, and `-s "-nolisten tcp" pytest` would
        // otherwise read as a command named `tcp`.
        let one_value = |stem: &str, before: &[&str], value: &str| {
            let mut args: Vec<String> = before.iter().map(|a| a.to_string()).collect();
            args.push(value.to_string());
            args.extend(argv("pytest -q"));
            wrapped_argv(stem, &args)
        };
        for (stem, before, value) in [
            ("xvfb-run", &["-s"][..], "-nolisten tcp"),
            ("xvfb-run", &["-as"], "-ac"),
            ("xvfb-run", &["--server-args"], "-ac"),
            ("xvfb-run", &[], "--server-args=-ac"),
            ("time", &["-f"], "Elapsed time: %e"),
            ("time", &["-pf"], "%e"),
            ("time", &["--form"], "%e"),
            ("sudo", &["-p"], "Password for %u: "),
            ("sudo", &["-u", "build", "--prompt"], "pw: "),
            ("sudo", &[], "--prom=pw"),
        ] {
            assert_eq!(
                one_value(stem, before, value),
                None,
                "{stem} {before:?} {value:?}"
            );
        }
        for (stem, args) in [
            ("xvfb-run", "-s -nolisten tcp pytest -q"),
            ("xvfb-run", "-s-ac pytest -q"),
            ("time", "-f Elapsed time: %e pytest -q"),
            ("time", "-f%e pytest -q"),
            ("sudo", "-p Password for %u: pytest -q"),
            ("sudo", "-ppw: pytest -q"),
        ] {
            assert_eq!(wrapped(stem, args), None, "{stem} {args}");
        }
        // Other value options still read, and the same letters after the command are its own.
        for (stem, args, cmd) in [
            ("sudo", "-u build -g wheel pytest -q", "pytest -q"),
            ("xvfb-run", "-a pytest -s", "pytest -s"),
            ("time", "-p make -f build.mk", "make -f build.mk"),
            ("sudo", "-u build ssh -p 2222 host", "ssh -p 2222 host"),
        ] {
            assert_eq!(wrapped(stem, args).as_deref(), Some(cmd), "{stem} {args}");
        }
    }

    #[test]
    fn grammars_are_consistent() {
        for g in GRAMMARS {
            let name = g.names[0];
            for c in g.short_text.chars() {
                assert!(g.short_values.contains(c), "{name} -{c} must take a value");
            }
            for long in g.long_text {
                assert!(
                    g.long_values.contains(long),
                    "{name} --{long} must take a value"
                );
            }
            let mut shorts: Vec<char> = [g.short_flags, g.short_values, g.short_stops]
                .concat()
                .chars()
                .collect();
            let count = shorts.len();
            shorts.sort_unstable();
            shorts.dedup();
            assert_eq!(shorts.len(), count, "{name} repeats a short option");
            let longs = [g.long_flags, g.long_values, g.long_optional, g.long_stops];
            let mut all: Vec<&str> = longs.iter().flat_map(|l| l.iter().copied()).collect();
            let count = all.len();
            all.sort_unstable();
            all.dedup();
            assert_eq!(all.len(), count, "{name} repeats a long option");
        }
    }

    #[test]
    fn a_command_must_look_like_a_program() {
        for tok in [
            "cargo",
            "./run.sh",
            "../bin/run",
            "~/bin/run",
            "_tool",
            "D:\\sim\\x.exe",
            "/usr/bin/x",
        ] {
            assert!(is_program(tok), "{tok}");
        }
        for tok in [
            "", ".", "..", "~", "./", "../", "~/", "//", ".\\", "/tmp/", "bin\\", "-x", "/nobreak",
            "42", "0.5", ".5", "%e", ":",
        ] {
            assert!(!is_program(tok), "{tok}");
        }
    }

    #[test]
    fn nested_wrappers_unwrap_one_level_at_a_time() {
        let outer = wrapped_argv("timeout", &argv("60 nice -n 5 env FOO=1 python3 x.py")).unwrap();
        assert_eq!(outer, argv("nice -n 5 env FOO=1 python3 x.py"));
        let middle = wrapped_argv(&outer[0], &outer[1..]).unwrap();
        assert_eq!(middle, argv("env FOO=1 python3 x.py"));
        let inner = wrapped_argv(&middle[0], &middle[1..]).unwrap();
        assert_eq!(inner, argv("python3 x.py"));
        assert!(!is_wrapper(&inner[0]));
    }

    #[test]
    fn unknown_programs_and_odd_arguments_never_panic() {
        assert!(!is_wrapper("solver") && !is_wrapper("") && is_wrapper("Sudo"));
        assert_eq!(wrapped_argv("solver", &argv("relief x")), None);
        for stem in GRAMMARS.iter().flat_map(|g| g.names.iter()) {
            for args in [
                vec![],
                vec![String::new()],
                vec!["-".to_string()],
                vec!["--".to_string()],
                vec!["--=".to_string()],
                vec!["-\u{e9}".to_string()],
                vec!["--".to_string(), String::new()],
                vec!["5".to_string(), "-".to_string()],
            ] {
                let _ = wrapped_argv(stem, &args);
            }
        }
    }
}
