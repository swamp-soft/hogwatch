//! hogwatch — native desktop monitor showing which AI agents, tools, games, and stray
//! processes are hogging your PC.

#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod ui;

#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use eframe::egui;
use hogwatch_engine::bench;
use hogwatch_engine::model::Frame;
use hogwatch_engine::sampler;
use hogwatch_engine::settings::{Settings, is_valid_interval};
use hogwatch_engine::theme::{ThemeRegistry, sanitize_theme_id};

const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(windows)]
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

const HELP: &str = "\
hogwatch — native process & AI agent monitor

USAGE:
  hogwatch [OPTIONS]

OPTIONS:
  --interval <SECS>     Sample interval: 0.5, 1, 2, or 5 seconds
  --theme <NAME>        Theme preset or custom theme (midnight, oled, nord, gruvbox, tokyo-night, catppuccin, daylight)
  --list-themes         List all built-in and custom themes and exit
  --export-theme <N> <P> Write a commented starter theme .ini based on theme N to path P
  --sensors             Open hardware detail with live readings and history
  --configure           Choose dashboard tiles and review sensor availability
  --room                Open the large-format Situation Room (R)
  --fullscreen          Start in full screen (F11 toggles)
  --new-window          Allow a second window (Windows)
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
    if args.iter().any(|a| a == "--agents") {
        ensure_console();
        std::process::exit(i32::from(hogwatch_engine::report::run(&args)));
    }
    let mut settings = Settings::load();
    let registry = ThemeRegistry::load();
    let mut bench_n: Option<usize> = None;
    let mut dump = false;
    let mut sensors = false;
    let mut configure = false;
    let mut room = false;
    let mut fullscreen = false;
    let mut new_window = false;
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
                ensure_console();
                print!("{HELP}\nAGENT REPORTS:\n{}", hogwatch_engine::report::HELP);
                return Ok(());
            }
            "-V" | "--version" => {
                ensure_console();
                println!("hogwatch {VERSION}");
                return Ok(());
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
            "--configure" => configure = true,
            "--room" => room = true,
            "--fullscreen" => fullscreen = true,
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

    if qa_panel.is_some() && (!room || qa_shot.is_none()) {
        cli_error("--qa-panel is only available with --room and --qa-shot");
    }
    if (room && (configure || sensors))
        || ((room || fullscreen)
            && (launch_tui || bench_n.is_some() || list_themes || export_theme.is_some()))
    {
        cli_error("--room and --fullscreen require a compatible desktop view");
    }
    if configure && (sensors || bench_n.is_some() || list_themes || export_theme.is_some()) {
        cli_error(
            "--configure opens dashboard preferences and cannot be combined with another mode",
        );
    }
    if dump && bench_n.is_none() {
        cli_error("--dump requires --bench <N>");
    }

    if list_themes {
        ensure_console();
        for t in registry.all() {
            let flags = match (t.light, t.oled_shift) {
                (true, _) => " [light]",
                (false, true) => " [OLED burn-in shift]",
                _ => "",
            };
            println!("{:<14} {}{} — {}", t.id, t.name, flags, t.description);
        }
        if let Some(dir) = hogwatch_engine::theme::themes_dir() {
            println!("\nCustom themes folder: {}", dir.display());
        }
        return Ok(());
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
        ensure_console();
        println!(
            "Wrote starter theme template based on '{}' to {out_path}",
            t.id
        );
        return Ok(());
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
                if sensors {
                    cmd.arg("--sensors");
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
        ensure_console();
        bench::run(n, dump);
        return Ok(());
    }

    // Single-instance guard: focus the existing window instead of spawning a duplicate OpenGL process.
    #[cfg(not(windows))]
    let _ = new_window;
    #[cfg(windows)]
    let _instance_guard = if qa_shot.is_none() && !new_window {
        match acquire_single_instance() {
            InstanceStatus::Acquired(guard) => Some(guard),
            InstanceStatus::AlreadyRunning => {
                activate_existing_window();
                return Ok(());
            }
            InstanceStatus::Failed => None,
        }
    } else {
        None
    };

    let size = qa_size.unwrap_or([settings.width, settings.height]);
    let slot: Arc<Mutex<Option<Arc<Frame>>>> = Arc::default();
    let (tx, rx) = mpsc::channel();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("hogwatch")
        .with_app_id("hogwatch")
        .with_inner_size(size)
        .with_fullscreen(fullscreen)
        .with_min_inner_size([720.0, 520.0])
        .with_icon(ui::widgets::app_icon());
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
        vsync: true,
        ..Default::default()
    };
    eframe::run_native(
        "hogwatch",
        options,
        Box::new(move |cc| {
            let initial_theme = registry.resolve(&settings.theme).clone();
            ui::theme::apply(&cc.egui_ctx, &initial_theme);
            let ctx = cc.egui_ctx.clone();
            let slot2 = slot.clone();
            let iv = Duration::from_secs_f32(settings.interval);
            let handle = std::thread::Builder::new()
                .name("sampler".into())
                .spawn(move || sampler::run(slot2, rx, move || ctx.request_repaint(), iv))
                .expect("spawn sampler thread");
            let mut app = ui::HogApp::new(slot, tx, handle, settings, registry);
            app.start_view(sensors, room);
            if configure {
                app.configure();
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
