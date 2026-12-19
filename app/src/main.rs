//! hogwatch — native desktop monitor showing which AI agents, tools, games, and stray
//! processes are hogging your PC.

#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod placement;
mod ui;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use eframe::egui;
use hogwatch_engine::dashboard::{Layout, Start};
use hogwatch_engine::demo;
use hogwatch_engine::displays::{Destination, Inventory, Position};
use hogwatch_engine::model::Frame;
use hogwatch_engine::sampler;
use hogwatch_engine::settings::{Settings, is_valid_interval};
use hogwatch_engine::theme::{ThemeRegistry, sanitize_theme_id};
use hogwatch_engine::{bench, cli};

const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(windows)]
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

const HELP: &str = "\
hogwatch — native process & AI agent monitor

USAGE:
  hogwatch [OPTIONS]
  hogwatch copy-agent-prompt [--print] [--portable]

OPTIONS:
  --interval <SECS>     Sample interval: 0.5, 1, 2, or 5 seconds
  --theme <NAME>        Theme preset or custom theme (hog, airceo, midnight, oled, nord,
                        gruvbox, tokyo-night, catppuccin, daylight)
  --list-themes         List all built-in and custom themes and exit
  --export-theme <N> <P> Write a commented starter theme .ini based on theme N to path P
  --hardware            CPU, GPUs, board, DIMMs and storage health as JSON
  --hardware-view [PAGE] Open F6. overview, cpu, gpu, board, memory, storage
  --displays            Report connected displays and window placements as JSON
  --sensors             Open hardware detail with live readings and history
  --io                  Open the I/O page: network and disk throughput, latency (F8)
  --memory              Open the Memory page (F9): RAM, cache, commit, paging, GPU memory
  --sensor-setup        Review sensor sources and optional helper access (F4)
  --queue <ACTION>      Coordinate tasks locally. See --queue --help
  --configure           Choose dashboard tiles and review sensor availability
  --dashboard           Open the dashboard even when set to start in another view
  --room                Open the large-format Situation Room (R)
  --fullscreen          Start in full screen (F11 toggles)
  --native-frame        Use the system title bar and borders
  --display-settings    Open display map and window placements (F3)
  --monitor <TARGET>    auto, primary, secondary, largest or number from --displays
  --placement <MODE>    center, fill, left, right, top, bottom or fullscreen
  --new-window          Allow another window of this type (Windows)
  -t, --tui             Launch the sibling hogwatch-tui terminal UI in a console
  --bench <N>           Headless benchmark: take N samples at 1 Hz (1..=3600)
  --dump                With --bench, print every classified group
  -h, --help            Print this help and exit
  -V, --version         Print version and exit

Windows PowerShell tip:
  For synchronous CLI output or the in-terminal TUI, run `hogwatch-tui`
  (or pipe `hogwatch --bench 10 | Out-Host`).
";

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if hogwatch_engine::onboarding::is_command(&args) {
        ensure_console();
        std::process::exit(i32::from(hogwatch_engine::onboarding::run(&args[1..])));
    }
    if args.as_slice() == ["--agent-guide"] {
        return cli_output(cli::agent_guide);
    }
    if args.iter().any(|arg| arg == "--hardware") {
        ensure_console();
        std::process::exit(i32::from(hogwatch_engine::hardware::run(&args)));
    }
    if args.first().is_some_and(|a| a == "--queue") {
        ensure_console();
        std::process::exit(i32::from(hogwatch_engine::queue::run(&args)));
    }
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "--displays" | "--monitors"))
    {
        ensure_console();
        std::process::exit(i32::from(hogwatch_engine::displays::run(&args)));
    }
    if args.iter().any(|a| a == "--agents") {
        ensure_console();
        std::process::exit(i32::from(hogwatch_engine::report::run(&args)));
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
    let mut dump = false;
    let mut sensors = false;
    let mut memory = false;
    let mut sensor_setup = false;
    let mut io = false;
    let mut specs = None;
    let mut configure = false;
    let mut dashboard = false;
    let mut room = false;
    let mut fullscreen = false;
    let mut native_frame = false;
    let mut new_window = false;
    let mut display_settings = false;
    let mut monitor = None;
    let mut position = None;
    let mut qa_displays = None;
    let mut launch_tui = false;
    let mut list_themes = false;
    let mut export_theme: Option<(String, String)> = None;
    let mut theme_override: Option<String> = None;
    let mut interval_override: Option<String> = None;
    let mut qa_shot: Option<PathBuf> = None;
    let mut qa_size: Option<[f32; 2]> = None;
    let mut qa_pos: Option<[f32; 2]> = None;
    let mut qa_hold: u32 = 0;
    let mut qa_panel = None;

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
                return cli_output(|out| writeln!(out, "hogwatch {VERSION}"));
            }
            "--hardware-view" if specs.is_none() => {
                use hogwatch_engine::hardware::Page;
                specs = Some(
                    if let Some(label) = args.get(i + 1).filter(|s| !s.starts_with('-')) {
                        i += 1;
                        Page::parse(label).unwrap_or_else(|| {
                            cli_error("Choose overview, cpu, gpu, board, memory or storage")
                        })
                    } else {
                        Page::Overview
                    },
                );
            }
            "--list-themes" => list_themes = true,
            "--export-theme" => {
                let (Some(name), Some(out_path)) = (args.get(i + 1), args.get(i + 2)) else {
                    cli_error("--export-theme requires <THEME> <PATH>");
                };
                export_theme = Some((name.clone(), out_path.clone()));
                i += 2;
            }
            "--theme" => {
                let Some(val) = args.get(i + 1) else {
                    cli_error("--theme requires a theme name (run --list-themes to see all)");
                };
                match sanitize_theme_id(val).and_then(|id| registry.find(&id)) {
                    Some(t) => {
                        settings.theme = t.id.clone();
                        theme_override = Some(t.id.clone());
                    }
                    None => cli_error(&format!(
                        "unknown --theme '{val}' (run --list-themes to see available themes)"
                    )),
                }
                i += 1;
            }
            "--dump" => dump = true,
            "--sensors" => sensors = true,
            "--io" => io = true,
            "--memory" => memory = true,
            "--sensor-setup" => sensor_setup = true,
            "--configure" => configure = true,
            "--display-settings" => {
                configure = true;
                display_settings = true;
            }
            "--monitor" if monitor.is_none() => {
                let Some(target) = args.get(i + 1).and_then(|v| Destination::parse(v)) else {
                    cli_error(
                        "--monitor requires auto, primary, secondary, largest or a display number",
                    );
                };
                monitor = Some(target);
                i += 2;
                continue;
            }
            "--placement" if position.is_none() => {
                let Some(mode) = args.get(i + 1).and_then(|v| Position::parse(v)) else {
                    cli_error(
                        "--placement requires center, fill, left, right, top, bottom or fullscreen",
                    );
                };
                position = Some(mode);
                i += 2;
                continue;
            }
            "--qa-demo" => {}
            "--qa-displays" if qa_displays.is_none() => {
                qa_displays =
                    Some(args.get(i + 1).cloned().unwrap_or_else(|| {
                        cli_error("--qa-displays requires a saved display report")
                    }));
                i += 2;
                continue;
            }
            "--dashboard" => dashboard = true,
            "--room" => room = true,
            "--fullscreen" => fullscreen = true,
            "--native-frame" => native_frame = true,
            "--new-window" => new_window = true,
            "--tui" | "-t" => launch_tui = true,
            "--interval" => {
                let Some(val) = args.get(i + 1) else {
                    cli_error("--interval requires a value (0.5, 1, 2, or 5)");
                };
                match val.parse::<f32>() {
                    Ok(v) if is_valid_interval(v) => {
                        settings.interval = v;
                        interval_override = Some(val.clone());
                    }
                    _ => cli_error(&format!(
                        "invalid --interval '{val}' (expected 0.5, 1, 2, or 5)"
                    )),
                }
                i += 1;
            }
            "--bench" => {
                let Some(val) = args.get(i + 1) else {
                    cli_error("--bench requires an integer count (1..=3600)");
                };
                match val.parse::<usize>() {
                    Ok(n) if (1..=3600).contains(&n) => bench_n = Some(n),
                    _ => cli_error(&format!(
                        "invalid --bench count '{val}' (expected 1..=3600)"
                    )),
                }
                i += 1;
            }
            "--qa-shot" => {
                let Some(val) = args.get(i + 1) else {
                    cli_error("--qa-shot requires a file path");
                };
                qa_shot = Some(PathBuf::from(val));
                i += 1;
            }
            "--qa-size" => {
                let Some(val) = args.get(i + 1) else {
                    cli_error("--qa-size requires WxH (e.g. 1240x820)");
                };
                match parse_pair(val, 'x') {
                    Some(p)
                        if (320.0..=4096.0).contains(&p[0]) && (240.0..=4096.0).contains(&p[1]) =>
                    {
                        qa_size = Some(p);
                    }
                    _ => cli_error(&format!(
                        "invalid --qa-size '{val}' (expected WxH within 320x240..4096x4096)"
                    )),
                }
                i += 1;
            }
            "--qa-panel" => {
                use ui::qa::RoomPanel;
                qa_panel = Some(match args.get(i + 1).map(String::as_str) {
                    Some("fans") => RoomPanel::Fans,
                    Some("controls") => RoomPanel::Controls,
                    Some("processes") => RoomPanel::Processes,
                    _ => cli_error("--qa-panel requires fans, controls or processes"),
                });
                i += 1;
            }
            "--qa-pos" => {
                let Some(val) = args.get(i + 1) else {
                    cli_error("--qa-pos requires X,Y");
                };
                match parse_pair(val, ',') {
                    Some(p) => qa_pos = Some(p),
                    None => cli_error(&format!("invalid --qa-pos '{val}'")),
                }
                i += 1;
            }
            "--qa-hold" => {
                let Some(val) = args.get(i + 1) else {
                    cli_error("--qa-hold requires an integer frame count");
                };
                match val.parse::<u32>() {
                    Ok(n) if n <= 600 => qa_hold = n,
                    _ => cli_error(&format!("invalid --qa-hold '{val}' (expected 0..=600)")),
                }
                i += 1;
            }
            other => cli_error(&format!(
                "unknown argument '{other}' (run with --help for usage)"
            )),
        }
        i += 1;
    }

    if qa_demo && (qa_shot.is_none() || specs.is_some() || sensor_setup) {
        cli_error("--qa-demo requires --qa-shot and a dashboard, room, sensor, I/O or memory view");
    }
    if qa_displays.is_some() && (!display_settings || qa_shot.is_none()) {
        cli_error("--qa-displays requires --display-settings and --qa-shot");
    }
    if (monitor.is_some() || position.is_some() || display_settings)
        && (launch_tui || bench_n.is_some() || list_themes || export_theme.is_some())
    {
        cli_error("Display placement requires a desktop view");
    }
    if position.is_some() && fullscreen {
        cli_error("Choose --placement or --fullscreen");
    }
    if sensor_setup
        && (configure
            || specs.is_some()
            || bench_n.is_some()
            || list_themes
            || export_theme.is_some()
            || qa_panel.is_some())
    {
        cli_error("--sensor-setup requires an interactive view or a sensor setup capture");
    }
    if qa_panel.is_some() && (!room || qa_shot.is_none()) {
        cli_error("--qa-panel is only available with --room and --qa-shot");
    }
    if specs.is_some()
        && (dashboard
            || room
            || sensors
            || io
            || memory
            || configure
            || display_settings
            || launch_tui
            || bench_n.is_some()
            || list_themes
            || export_theme.is_some())
    {
        cli_error("--hardware-view opens a dedicated desktop view");
    }
    if [dashboard, room, sensors, io, memory]
        .into_iter()
        .filter(|v| *v)
        .count()
        > 1
    {
        cli_error("Choose only one of --dashboard, --room, --sensors, --io or --memory");
    }
    if (room && configure && !display_settings)
        || ((dashboard || room || fullscreen)
            && (launch_tui || bench_n.is_some() || list_themes || export_theme.is_some()))
    {
        cli_error("--dashboard, --room and --fullscreen require a compatible desktop view");
    }
    if configure
        && (sensors || io || memory || bench_n.is_some() || list_themes || export_theme.is_some())
    {
        cli_error(
            "--configure opens dashboard preferences and cannot be combined with another mode",
        );
    }
    if dump && bench_n.is_none() {
        cli_error("--dump requires --bench <N>");
    }

    if list_themes {
        return cli_output(|out| cli::list_themes(out, &registry));
    }

    if let Some((name, out_path)) = export_theme {
        let Some(t) = sanitize_theme_id(&name).and_then(|id| registry.find(&id)) else {
            cli_error(&format!(
                "unknown theme '{name}' (run --list-themes to see available themes)"
            ));
        };
        if let Err(e) = std::fs::write(&out_path, t.export_template()) {
            cli_error(&format!("failed writing {out_path}: {e}"));
        }
        return cli_output(|out| {
            writeln!(
                out,
                "Wrote starter theme template based on '{}' to {out_path}",
                t.id
            )
        });
    }

    if launch_tui {
        // Spawn `hogwatch-tui.exe` in its own console window so it never fights the parent shell
        // for stdin (a GUI-subsystem launcher returns immediately to interactive shells).
        if let Ok(exe) = std::env::current_exe() {
            let sib = exe.with_file_name(format!("hogwatch-tui{}", std::env::consts::EXE_SUFFIX));
            if sib.exists() {
                let mut cmd = std::process::Command::new(&sib);
                if configure {
                    cmd.arg("--configure");
                }
                if sensor_setup {
                    cmd.arg("--sensor-setup");
                } else if sensors {
                    cmd.arg("--sensors");
                } else if io {
                    cmd.arg("--io");
                } else if memory {
                    cmd.arg("--memory");
                }
                if let Some(t) = &theme_override {
                    cmd.arg("--theme").arg(t);
                }
                if let Some(iv) = &interval_override {
                    cmd.arg("--interval").arg(iv);
                }
                #[cfg(unix)]
                {
                    use std::os::unix::process::CommandExt;
                    cli_error(&format!(
                        "failed to launch {}: {}",
                        sib.display(),
                        cmd.exec()
                    ));
                }
                #[cfg(windows)]
                match cmd.creation_flags(CREATE_NEW_CONSOLE).spawn() {
                    Ok(_) => return Ok(()),
                    Err(e) => cli_error(&format!("failed to launch {}: {e}", sib.display())),
                }
            }
        }
        cli_error("Sibling hogwatch-tui not found, run `hogwatch-tui` directly.");
    }

    if let Some(n) = bench_n {
        return cli_output(|out| bench::run(n, dump, out));
    }

    let layout = if qa_demo {
        Layout::default()
    } else {
        Layout::load()
    };
    let start = if dashboard || specs.is_some() {
        Start::Dashboard
    } else if room {
        Start::Room
    } else if sensors {
        Start::Sensors
    } else {
        layout.start
    };
    let opening_room = start == Start::Room;
    // Reuse a dashboard and a dedicated Room independently on Windows.
    // Explicitly requesting another window still bypasses both guards.
    let title = if qa_shot.is_some() {
        "hogwatch · QA"
    } else if opening_room && new_window {
        "hogwatch · Situation Room · Extra"
    } else if new_window {
        "hogwatch · Extra"
    } else if opening_room {
        "hogwatch · Situation Room"
    } else {
        "hogwatch"
    };
    #[cfg(windows)]
    let _instance_guard = if qa_shot.is_none() && !new_window {
        match acquire_single_instance(opening_room) {
            InstanceStatus::Acquired(guard) => Some(guard),
            InstanceStatus::AlreadyRunning => {
                activate_existing_window(title);
                return Ok(());
            }
            InstanceStatus::Failed => None,
        }
    } else {
        None
    };

    let size = qa_size.unwrap_or([settings.width, settings.height]);
    let mut rule = layout.displays.rule(opening_room).clone();
    if let Some(dest) = monitor {
        rule.monitor = dest;
    }
    if fullscreen {
        rule.position = Position::Fullscreen;
    }
    if let Some(mode) = position {
        rule.position = mode;
    }
    let plan = if qa_shot.is_none() {
        Inventory::probe().plan(&rule, opening_room, size)
    } else {
        None
    };
    let replay = qa_displays.map(|file| {
        Inventory::read_capture(std::path::Path::new(&file))
            .unwrap_or_else(|| cli_error("Invalid --qa-displays report"))
    });
    let slot: Arc<Mutex<Option<Arc<Frame>>>> = Arc::default();
    let (tx, rx) = mpsc::channel();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(title)
        .with_decorations(native_frame)
        .with_app_id("hogwatch")
        .with_inner_size(size)
        .with_fullscreen(
            qa_shot.is_none() && plan.is_none() && rule.position == Position::Fullscreen,
        )
        .with_min_inner_size([720.0, 520.0])
        .with_icon(ui::widgets::app_icon_for(
            registry.resolve(&settings.theme).id == hogwatch_engine::theme::AIRCEO_ID,
        ));
    if let Some(p) = plan {
        viewport = placement::initial(viewport, p);
    }
    if settings.on_top && qa_shot.is_none() {
        viewport = viewport.with_always_on_top();
    }
    if qa_shot.is_some() {
        // Never steal focus from what the user is doing while capturing.
        viewport = viewport.with_active(false);
        if let Some(p) = qa_pos {
            viewport = viewport.with_position(p);
        }
    }
    let options = eframe::NativeOptions {
        viewport,
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: true,
            ..Default::default()
        },
        ..Default::default()
    };
    eframe::run_native(
        "hogwatch",
        options,
        Box::new(move |cc| {
            ui::chrome::install(cc, native_frame);
            let initial_theme = registry.resolve(&settings.theme).clone();
            ui::theme::apply(&cc.egui_ctx, &initial_theme);
            let ctx = cc.egui_ctx.clone();
            let slot2 = slot.clone();
            let iv = Duration::from_secs_f32(settings.interval);
            let handle = std::thread::Builder::new()
                .name("sampler".into())
                .spawn(move || {
                    if qa_demo {
                        let publish = |frame| {
                            let frame = Some(Arc::new(frame));
                            *slot2.lock().unwrap_or_else(|e| e.into_inner()) = frame;
                            ctx.request_repaint();
                        };
                        return demo::run(publish, &rx);
                    }
                    sampler::run(slot2, rx, move || ctx.request_repaint(), iv)
                })
                .expect("spawn sampler thread");
            let mut app = ui::HogApp::new(slot, tx, Some(handle), settings, registry, layout, plan);
            app.start_view(start);
            if io {
                app.open_io();
            }
            if memory {
                app.show_memory();
            }
            if sensor_setup {
                app.sensor_setup();
            }
            if let Some(page) = specs {
                app.show_specs(page);
            }
            if display_settings {
                app.display_settings(replay);
            } else if configure {
                app.configure();
            }
            if qa_demo {
                app = app.with_demo();
            }
            Ok(Box::new(match qa_shot {
                Some(p) => app.with_qa(p, qa_hold, qa_panel),
                None => app,
            }))
        }),
    )
}

fn parse_pair(v: &str, sep: char) -> Option<[f32; 2]> {
    let (a, b) = v.split_once(sep)?;
    let x: f32 = a.trim().parse().ok()?;
    let y: f32 = b.trim().parse().ok()?;
    if x.is_finite() && y.is_finite() {
        Some([x, y])
    } else {
        None
    }
}

fn cli_output(
    write: impl FnOnce(&mut dyn std::io::Write) -> std::io::Result<()>,
) -> eframe::Result {
    ensure_console();
    let status = cli::output(write);
    if status != 0 {
        std::process::exit(i32::from(status));
    }
    Ok(())
}

fn cli_error(msg: &str) -> ! {
    if ensure_console() {
        eprintln!("error: {msg}");
    } else {
        show_error_dialog(msg);
    }
    std::process::exit(2);
}

#[cfg(windows)]
mod platform_windows;
#[cfg(windows)]
use platform_windows::*;

#[cfg(not(windows))]
fn ensure_console() -> bool {
    true
}
#[cfg(not(windows))]
fn show_error_dialog(msg: &str) {
    eprintln!("error: {msg}");
}
