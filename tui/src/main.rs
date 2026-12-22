//! `hogwatch-tui` — Native TrueColor ASCII/Braille Terminal UI & synchronous CLI for hogwatch.
//!
//! Built on the Windows console subsystem so interactive input, mouse events, alternate-screen rendering,
//! `--bench`, `--help`, and `--version` work synchronously in PowerShell, cmd, and Windows Terminal with
//! ~9 MB RAM and zero GPU driver overhead.

mod app;
mod canvas;
mod term;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use hogwatch_engine::dashboard::Layout;
use hogwatch_engine::export;
use hogwatch_engine::model::Frame;
use hogwatch_engine::sampler::{self, Sampler};
use hogwatch_engine::settings::{Settings, is_valid_interval};
use hogwatch_engine::theme::{ThemeRegistry, sanitize_theme_id};
use hogwatch_engine::{bench, cli};

use crate::app::TuiApp;
use crate::canvas::Canvas;
use crate::term::Terminal;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
hogwatch-tui — TrueColor terminal monitor & CLI for hogwatch

USAGE:
  hogwatch-tui [OPTIONS]
  hogwatch-tui copy-agent-prompt [--print] [--portable]

OPTIONS:
  --interval <SECS>      Sample interval: 0.5, 1, 2, or 5 seconds (persisted)
  --theme <NAME>         Theme preset or custom theme (hog, airceo, midnight, oled, nord,
                         gruvbox, tokyo-night, catppuccin, daylight)
  --list-themes          List all built-in and custom themes and exit
  --export-theme <N> <P> Write a commented starter theme .ini based on theme N to path P
  --bench <N>            Headless benchmark: take N samples at 1 Hz and print summary
  --dump                 With --bench, print every classified process group
  --display-view         Open the read-only display inspector (F3)
  --sensor-setup         Inspect sensor coverage and providers (F4)
  --agent-view           Agent workloads, estimated slots and task queue (F5)
  --hardware-view [PAGE] Hardware specs (F6). overview, cpu, gpu, board, memory, storage
  --room                 Situation Room (F7)
  --queue <ACTION>       Coordinate tasks locally. See --queue --help
  --hardware             CPU, GPUs, board, DIMMs and storage health as JSON
  --displays             Report display state and placement as JSON. Use --jsonl to watch
  --sensors              Open hardware sensors or use with --jsonl to log hardware
  --io                   Open I/O (F8): network and disk throughput, latency. With --jsonl,
                         stream totals, interfaces, disks, probes, TCP and Wi-Fi
  --no-probes            With --io --jsonl, send no latency probes (counters only)
  --memory               Open the Memory page (F9) or use with --jsonl to log memory
  --configure            Choose dashboard tiles and review sensor availability
  --jsonl <N>            Stream N process snapshots as NDJSON to stdout (for DuckDB/Parquet)
  --tui-shot <PATH>      Capture a live TUI frame to PATH (UTF-8 text) and exit
  --tui-size <WxH>       Dimensions for --tui-shot (default: 132x38)
  --ansi                 With --tui-shot, include 24-bit ANSI TrueColor escapes
  --qa-demo              With --tui-shot, show invented data instead of this machine
  -h, --help             Print this help and exit
  -V, --version          Print version and exit

KEYS (inside TUI):
  ↑/↓ j/k Nav   ←/→ Expand/Collapse   / Filter   1-7 Tabs   c/m/g/v/n Sort
  F2 Configure  F3 Displays  F4 Sensor setup  F5 Agents  F6 Specs  F7 Room  F8 I/O  F9 Memory  s Sensors  p Theme   d Inspect   Space Pause   z Compact   ? Help   q Quit
";

enum Mode {
    Interactive,
    Bench {
        n: usize,
        dump: bool,
    },
    Jsonl {
        n: usize,
    },
    Shot {
        path: PathBuf,
        w: u16,
        h: u16,
        ansi: bool,
    },
}

fn cli_output(write: impl FnOnce(&mut dyn std::io::Write) -> std::io::Result<()>) -> ExitCode {
    ExitCode::from(cli::output(write))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if hogwatch_engine::onboarding::is_command(&args) {
        return ExitCode::from(hogwatch_engine::onboarding::run(&args[1..]));
    }
    if args.as_slice() == ["--agent-guide"] {
        return cli_output(cli::agent_guide);
    }
    if args.iter().any(|arg| arg == "--hardware") {
        return ExitCode::from(hogwatch_engine::hardware::run(&args));
    }
    if args.first().is_some_and(|a| a == "--queue") {
        return ExitCode::from(hogwatch_engine::queue::run(&args));
    }
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "--displays" | "--monitors"))
    {
        return ExitCode::from(hogwatch_engine::displays::run(&args));
    }
    if args.iter().any(|a| a == "--agents") {
        return ExitCode::from(hogwatch_engine::report::run(&args));
    }
    // Invented data gets default settings too, so captures come out the same everywhere.
    let qa_demo = args.iter().any(|arg| arg == "--qa-demo");
    let mut settings = if qa_demo {
        Settings::default()
    } else {
        Settings::load()
    };
    let registry = ThemeRegistry::load();
    let mut bench_n: Option<usize> = None;
    let mut jsonl_n: Option<usize> = None;
    let mut dump = false;
    let mut sensors = false;
    let mut io = false;
    let mut no_probes = false;
    let mut memory = false;
    let mut configure = false;
    let mut display_view = false;
    let mut sensor_setup = false;
    let mut agent_view = false;
    let mut specs = None;
    let mut room = false;
    let mut shot_path: Option<PathBuf> = None;
    let mut shot_size: Option<(u16, u16)> = None;
    let mut shot_ansi = false;
    let mut list_themes = false;
    let mut export_theme: Option<(String, PathBuf)> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                return cli_output(|out| {
                    write!(
                        out,
                        "{HELP}\nAGENT REPORTS:\n{}",
                        hogwatch_engine::report::HELP
                    )
                });
            }
            "-V" | "--version" => {
                return cli_output(|out| writeln!(out, "hogwatch-tui {VERSION}"));
            }
            "--sensors" => sensors = true,
            "--io" => io = true,
            "--no-probes" => no_probes = true,
            "--memory" => memory = true,
            "--configure" => configure = true,
            "--display-view" => display_view = true,
            "--sensor-setup" => sensor_setup = true,
            "--agent-view" => agent_view = true,
            "--room" => room = true,
            "--hardware-view" if specs.is_none() => {
                use hogwatch_engine::hardware::Page;
                specs = Some(
                    if let Some(name) = args.get(i + 1).filter(|s| !s.starts_with('-')) {
                        i += 1;
                        let Some(page) = Page::parse(name) else {
                            eprintln!("error: use overview, cpu, gpu, board, memory or storage");
                            return ExitCode::from(2);
                        };
                        page
                    } else {
                        Page::Overview
                    },
                );
            }
            "--dump" => dump = true,
            "--ansi" => shot_ansi = true,
            "--qa-demo" => {}
            "--list-themes" => list_themes = true,
            "--theme" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --theme requires a name (run --list-themes to see all)");
                    return ExitCode::from(2);
                };
                match sanitize_theme_id(val).and_then(|id| registry.find(&id)) {
                    Some(t) => settings.theme = t.id.clone(),
                    None => {
                        eprintln!(
                            "error: unknown --theme '{val}' (run --list-themes to see available themes)"
                        );
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            "--export-theme" => {
                let (Some(name), Some(out_path)) = (args.get(i + 1), args.get(i + 2)) else {
                    eprintln!("error: --export-theme requires <THEME> <PATH>");
                    return ExitCode::from(2);
                };
                export_theme = Some((name.clone(), PathBuf::from(out_path)));
                i += 2;
            }
            "--interval" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --interval requires a value (0.5, 1, 2, or 5)");
                    return ExitCode::from(2);
                };
                match val.parse::<f32>() {
                    Ok(v) if is_valid_interval(v) => settings.interval = v,
                    _ => {
                        eprintln!("error: invalid --interval '{val}' (expected 0.5, 1, 2, or 5)");
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            "--bench" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --bench requires an integer count (1..=3600)");
                    return ExitCode::from(2);
                };
                match val.parse::<usize>() {
                    Ok(n) if (1..=3600).contains(&n) => bench_n = Some(n),
                    _ => {
                        eprintln!("error: invalid --bench count '{val}' (expected 1..=3600)");
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            "--jsonl" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --jsonl requires a sample count (1..=86400)");
                    return ExitCode::from(2);
                };
                match val.parse::<usize>() {
                    Ok(n) if (1..=86_400).contains(&n) => jsonl_n = Some(n),
                    _ => {
                        eprintln!("error: invalid --jsonl count '{val}' (expected 1..=86400)");
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            "--tui-shot" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --tui-shot requires an output file path");
                    return ExitCode::from(2);
                };
                shot_path = Some(PathBuf::from(val));
                i += 1;
            }
            "--tui-size" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("error: --tui-size requires WxH (e.g. 132x38)");
                    return ExitCode::from(2);
                };
                let parsed = val
                    .split_once('x')
                    .and_then(|(a, b)| Some((a.parse::<u16>().ok()?, b.parse::<u16>().ok()?)));
                match parsed {
                    Some((w, h)) if (60..=500).contains(&w) && (18..=200).contains(&h) => {
                        shot_size = Some((w, h))
                    }
                    _ => {
                        eprintln!(
                            "error: invalid --tui-size '{val}' (expected WxH within 60x18..500x200)"
                        );
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            other => {
                eprintln!("error: unknown argument '{other}' (run with --help for usage)");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let views = [
        configure,
        display_view,
        sensor_setup,
        agent_view,
        specs.is_some(),
        room,
    ]
    .into_iter()
    .filter(|v| *v)
    .count();
    if views > 0
        && (views > 1
            || sensors
            || io
            || memory
            || bench_n.is_some()
            || jsonl_n.is_some()
            || list_themes
            || export_theme.is_some())
    {
        eprintln!("error: choose a single interactive view, alone or with --tui-shot");
        return ExitCode::from(2);
    }
    if sensors && (bench_n.is_some() || list_themes || export_theme.is_some()) {
        eprintln!("error: use --sensors alone, with --jsonl, or with --tui-shot");
        return ExitCode::from(2);
    }
    if io && (sensors || memory || bench_n.is_some() || list_themes || export_theme.is_some()) {
        eprintln!("error: use --io alone, with --jsonl, or with --tui-shot");
        return ExitCode::from(2);
    }
    if no_probes && !(io && jsonl_n.is_some()) {
        eprintln!("error: --no-probes requires --io --jsonl <N>");
        return ExitCode::from(2);
    }
    if memory && (sensors || bench_n.is_some() || list_themes || export_theme.is_some()) {
        eprintln!("error: use --memory alone, with --jsonl, or with --tui-shot");
        return ExitCode::from(2);
    }
    let mode_count = usize::from(bench_n.is_some())
        + usize::from(jsonl_n.is_some())
        + usize::from(shot_path.is_some())
        + usize::from(list_themes)
        + usize::from(export_theme.is_some());
    if mode_count > 1 {
        eprintln!(
            "error: --bench, --jsonl, --tui-shot, --list-themes, and --export-theme cannot be combined"
        );
        return ExitCode::from(2);
    }
    if dump && bench_n.is_none() {
        eprintln!("error: --dump requires --bench <N>");
        return ExitCode::from(2);
    }
    if (shot_ansi || shot_size.is_some()) && shot_path.is_none() {
        eprintln!("error: --ansi and --tui-size require --tui-shot <PATH>");
        return ExitCode::from(2);
    }
    if qa_demo
        && (shot_path.is_none()
            || configure
            || display_view
            || sensor_setup
            || agent_view
            || specs.is_some())
    {
        eprintln!(
            "error: --qa-demo requires --tui-shot and a dashboard, room, sensor, I/O or memory view"
        );
        return ExitCode::from(2);
    }

    if list_themes {
        return cli_output(|out| cli::list_themes(out, &registry));
    }

    if let Some((name, out_path)) = export_theme {
        let Some(t) = sanitize_theme_id(&name).and_then(|id| registry.find(&id)) else {
            eprintln!("error: unknown theme '{name}' (run --list-themes to see available themes)");
            return ExitCode::from(2);
        };
        if let Err(e) = std::fs::write(&out_path, t.export_template()) {
            eprintln!("error writing {}: {e}", out_path.display());
            return ExitCode::FAILURE;
        }
        return cli_output(|out| {
            writeln!(
                out,
                "Wrote starter theme template based on '{}' to {}",
                t.id,
                out_path.display()
            )?;
            if let Some(dir) = hogwatch_engine::theme::themes_dir() {
                writeln!(
                    out,
                    "Drop edited .ini files into {} and launch with --theme <filename>.",
                    dir.display()
                )?;
            }
            Ok(())
        });
    }

    let mode = if let Some(path) = shot_path {
        let (w, h) = shot_size.unwrap_or((132, 38));
        Mode::Shot {
            path,
            w,
            h,
            ansi: shot_ansi,
        }
    } else if let Some(n) = bench_n {
        Mode::Bench { n, dump }
    } else if let Some(n) = jsonl_n {
        Mode::Jsonl { n }
    } else {
        Mode::Interactive
    };

    let launch = Launch {
        sensors,
        io,
        memory,
        configure,
        display_view,
        sensor_setup,
        agent_view,
        specs,
        room,
    };
    match mode {
        Mode::Bench { n, dump } => cli_output(|out| bench::run(n, dump, out)),
        Mode::Jsonl { n } => cli_output(|out| {
            let iv = Duration::from_secs_f32(settings.interval);
            if memory {
                hogwatch_engine::memory::stream_jsonl(n, iv, out)
            } else if sensors {
                hogwatch_engine::sensors::stream_jsonl(n, iv, out)
            } else if io {
                let layout = Layout::load();
                hogwatch_engine::iostats::stream_jsonl(
                    n,
                    iv,
                    !no_probes,
                    layout.probe_targets(),
                    out,
                )
            } else {
                export::stream_jsonl(n, iv, out)
            }
        }),
        Mode::Shot { path, w, h, ansi } => {
            let shot = if qa_demo {
                demo_shot(&settings, registry, launch)
            } else {
                live_shot(&settings, registry, launch)
            };
            match shot {
                Ok(app) => write_shot(&path, w, h, ansi, app),
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        Mode::Interactive => run_interactive(&settings, registry, launch),
    }
}

struct Launch {
    sensors: bool,
    io: bool,
    memory: bool,
    configure: bool,
    display_view: bool,
    sensor_setup: bool,
    agent_view: bool,
    specs: Option<hogwatch_engine::hardware::Page>,
    room: bool,
}

impl Launch {
    fn apply(self, app: &mut TuiApp) {
        if self.sensors
            || self.io
            || self.configure
            || self.display_view
            || self.sensor_setup
            || self.agent_view
            || self.specs.is_some()
        {
            app.hide_room();
        }
        app.sensors.open |= self.sensors;
        if self.io {
            app.open_io();
        }
        if self.memory {
            app.show_memory();
        }
        if self.configure {
            app.configure();
        } else if self.display_view {
            app.show_displays();
        } else if self.sensor_setup {
            app.show_setup();
        } else if self.agent_view {
            app.show_agents();
        } else if let Some(page) = self.specs {
            app.show_specs(page);
        } else if self.room {
            app.show_room();
        }
    }
}

fn shot_app(frame: Frame, settings: &Settings, registry: ThemeRegistry) -> TuiApp {
    let (tx, _rx) = mpsc::channel();
    let mut app = TuiApp::new(
        Arc::new(Mutex::new(None)),
        tx,
        settings,
        registry,
        Layout::load(),
    );
    app.load_qa_frame(Arc::new(frame));
    app
}

/// The view with the data the README screenshots use. Starts no collector.
fn demo_shot(
    settings: &Settings,
    registry: ThemeRegistry,
    launch: Launch,
) -> Result<TuiApp, String> {
    // The example frame carries the desktop's own cost. The terminal's is smaller.
    let mut frame = hogwatch_engine::demo::frame(1);
    frame.self_mem = 9 << 20;
    frame.sample_cost = Duration::from_micros(8900);
    frame.snap_cost = Duration::from_micros(6100);
    frame.gpu_cost = Duration::from_micros(1800);
    let mut app = shot_app(frame, settings, registry).with_demo();
    launch.apply(&mut app);
    Ok(app)
}

fn live_shot(
    settings: &Settings,
    registry: ThemeRegistry,
    launch: Launch,
) -> Result<TuiApp, String> {
    let mut s = Sampler::new().with_memory();
    let _ = s.sample();
    std::thread::sleep(Duration::from_millis(350));
    let mut last = None;
    for _ in 0..4 {
        if let Some(f) = s.sample() {
            last = Some(f);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let frame = last.ok_or("failed to capture live frame")?;
    let mut app = shot_app(frame, settings, registry);
    launch.apply(&mut app);
    if app.needs_sensors() {
        app.sensors.capture().map_err(|e| e.to_string())?;
    }
    app.capture_io().map_err(|e| e.to_string())?;
    app.wait_specs().map_err(|e| e.to_string())?;
    Ok(app)
}

fn write_shot(path: &Path, w: u16, h: u16, ansi: bool, mut app: TuiApp) -> ExitCode {
    let mut canvas = Canvas::new(w, h);
    app.render(&mut canvas);
    let content = if ansi {
        canvas.to_full_ansi()
    } else {
        canvas.to_plain_text()
    };
    if let Err(e) = std::fs::write(path, content) {
        eprintln!("error writing {}: {e}", path.display());
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run_interactive(settings: &Settings, registry: ThemeRegistry, launch: Launch) -> ExitCode {
    let mut term = match Terminal::enter() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let slot = Arc::new(Mutex::new(None));
    let (tx, rx) = mpsc::channel();
    let slot2 = slot.clone();
    let iv = Duration::from_secs_f32(settings.interval);
    let handle = std::thread::Builder::new()
        .name("sampler".into())
        .spawn(move || sampler::run(slot2, rx, || {}, iv))
        .expect("spawn sampler thread");

    let mut app = TuiApp::new(slot, tx, settings, registry, Layout::load());
    launch.apply(&mut app);
    let mut last_prefs = app.prefs_snapshot();
    let (w, h) = term.size();
    if let Err(error) = app.wait_specs() {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }
    let mut canvas = Canvas::new(w, h);
    let mut dirty = true;
    let mut write_failed = false;

    while !app.quit {
        if app.tick() {
            dirty = true;
        }
        if dirty {
            let (tw, th) = term.size();
            canvas.resize(tw, th);
            if app
                .present(&mut canvas, |text| term.write_frame(text))
                .is_err()
            {
                write_failed = true;
                break;
            }
            dirty = false;
        }
        if let Some(ev) = term.poll(80) {
            app.handle_event(ev);
            let now_prefs = app.prefs_snapshot();
            if now_prefs != last_prefs {
                app.save_settings();
                last_prefs = now_prefs;
            }
            dirty = true;
        }
    }

    app.save_settings();
    app.close_sampler();
    drop(term);
    // Bounded join so a blocked PDH query can never leave the process wedged after exit.
    let deadline = Instant::now() + Duration::from_secs(2);
    while !handle.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    if handle.is_finished() {
        let _ = handle.join();
    }
    if write_failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
