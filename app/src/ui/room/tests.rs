use super::*;
use egui::{Event, FullOutput, Pos2, RawInput, Shape};
use hogwatch_core::{AgentKind, Role, ToolKind};
use hogwatch_engine::model::Proc;

fn sample() -> Frame {
    let mut f = Frame::default();
    f.groups.push(Group {
        key: 0xabcdef,
        kind: OwnerKind::Agent,
        agent: Some(AgentKind::Codex),
        title: "Private caption".into(),
        subtitle: "Private subtitle".into(),
        members: vec![0, 1],
        cpu: 1.,
        cpu_avg_10m: 1.,
        mem: 1234,
        commit: 0,
        gpu: None,
        vram: 0,
        vram_unknown: true,
        spark: vec![1.].into(),
        flags: vec![],
        worst: None,
    });
    for (pid, ct, role) in [(10001, 23, Role::Plain), (10002, 24, Role::Launcher)] {
        f.procs.push(Proc {
            pid,
            ppid: 0,
            create_time: ct,
            group: 0,
            tree_parent: None,
            image: "build".into(),
            label: "Private label".into(),
            exe: None,
            cmdline: Some("Private arguments".into()),
            role,
            tool: ToolKind::Build,
            cpu: 1.,
            cpu_avg_10m: 1.,
            mem: 1234,
            commit: 0,
            working_set: 0,
            gpu: None,
            gpu_engine: Default::default(),
            vram: None,
            vram_raw: 0,
            age_secs: 1,
            threads: 1,
            handles: 1,
            handle_delta_10m: 0,
            thread_delta_10m: 0,
            io_available: false,
            handles_available: false,
            io_read: 0,
            io_write: 0,
            orphaned: false,
            hung_secs: 0,
            flags: vec![],
            worst: None,
        });
    }
    f
}

fn text_rect(frame: &FullOutput, text: &str) -> Option<Rect> {
    frame.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.text().contains(text) => {
            Some(Rect::from_min_size(t.pos, t.galley.size()))
        }
        _ => None,
    })
}

#[test]
fn management_requires_unlock_and_a_stable_selection() {
    for size in [
        vec2(720., 520.),
        vec2(853., 960.),
        vec2(1920., 1080.),
        vec2(1280., 1440.),
    ] {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut room = Room::default();
        room.open(true);
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let f = sample();
        let draw = |room: &mut Room, events| {
            let mut action = Action::Stay;
            let output = theme::headless(
                &ctx,
                RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    action = room.show(
                        ui,
                        View {
                            frame: &f,
                            monitor: &Monitor::default(),
                            layout: &Layout::default(),
                            interval: 1.,
                            paused: false,
                            fullscreen: false,
                            theme_name: "midnight",
                            io: None,
                        },
                    );
                },
            );
            (output, action)
        };
        let click = |room: &mut Room, name: &str| {
            let (out, _) = draw(room, vec![]);
            let rect =
                text_rect(&out, name).unwrap_or_else(|| panic!("{name} missing at {size:?}"));
            assert!(screen.contains_rect(rect), "{name} off screen at {size:?}");
            let pos = rect.center();
            let mut result = Action::Stay;
            for pressed in [true, false] {
                result = draw(
                    room,
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                )
                .1;
            }
            result
        };
        let out = draw(&mut room, vec![]).0;
        for hidden in ["Private", "Fans…", "Processes…", "End group…"] {
            assert!(text_rect(&out, hidden).is_none());
        }
        click(&mut room, "abcdef");
        assert_eq!(room.focus, Some(0xabcdef));
        assert!(text_rect(&draw(&mut room, vec![]).0, "Processes…").is_none());
        click(&mut room, "Locked");
        assert!(room.unlocked);
        assert!(matches!(click(&mut room, "Fans…"), Action::Fans));
        assert!(matches!(
            click(&mut room, "Processes…"),
            Action::Processes(0)
        ));
        let action = click(&mut room, "End group…");
        if cfg!(windows) {
            let Action::Confirm(plan) = action else {
                panic!("expected a review plan")
            };
            assert_eq!(plan.targets.len(), 1);
            assert_eq!(
                (plan.targets[0].pid, plan.targets[0].create_time),
                (10001, 23)
            );
        } else {
            assert!(matches!(action, Action::Stay));
        }
        room.escape();
        assert!(!room.unlocked && room.open);
        click(&mut room, "Locked");
        click(&mut room, "Unlocked");
        assert!(!room.unlocked);
        room.open(false);
        room.open(true);
        assert!(!room.unlocked && room.focus.is_none());
    }
}

#[test]
fn idle_agent_panel_yields_to_workloads_unless_explicitly_requested_alone() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut f = sample();
    f.groups[0].kind = OwnerKind::App;
    f.groups[0].agent = None;
    let mut room = Room::default();
    room.open(true);
    for others in [true, false] {
        let mut layout = Layout::default();
        layout.set_panel(Panel::Workloads, others);
        let out = theme::headless(
            &ctx,
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720., 520.))),
                ..Default::default()
            },
            |ui| {
                let _ = room.show(
                    ui,
                    View {
                        frame: &f,
                        monitor: &Monitor::default(),
                        layout: &layout,
                        interval: 1.,
                        paused: false,
                        fullscreen: false,
                        theme_name: "midnight",
                        io: None,
                    },
                );
            },
        );
        assert_eq!(text_rect(&out, "Agent activity").is_some(), !others);
        assert_eq!(text_rect(&out, "Other workloads").is_some(), others);
        assert!(text_rect(&out, "-0.0").is_none());
    }
}
