use super::*;
use crate::term::{Event, Modifiers};
use hogwatch_core::{AgentKind, OwnerKind};
use hogwatch_engine::{
    dashboard::Layout, model::Group, queue::Queue, settings::Settings, theme::ThemeRegistry,
};
use std::sync::{Arc, Mutex};

fn group(key: u64, cpu: f32) -> Group {
    Group {
        key,
        kind: OwnerKind::Agent,
        agent: Some(AgentKind::Antigravity),
        title: "SENSITIVE-GROUP".into(),
        subtitle: "SENSITIVE-SUBTITLE".into(),
        members: vec![],
        cpu,
        cpu_avg_10m: cpu,
        mem: key * (1 << 20),
        commit: 0,
        gpu: None,
        vram: 0,
        vram_unknown: true,
        spark: Arc::from([0.1, 0.5, cpu]),
        flags: vec![],
        worst: None,
    }
}

fn press(app: &mut TuiApp, key: Key) {
    app.handle_event(Event::Key(key, Modifiers::default()));
}

fn agent_screen() -> TuiApp {
    let (tx, _rx) = mpsc::channel();
    let mut app = TuiApp::new(
        Arc::new(Mutex::new(None)),
        tx,
        &Settings::default(),
        ThemeRegistry::load(),
        Layout::default(),
    );
    let mut f = Frame {
        logical_cpus: 8,
        cpu: 0.5,
        groups: (1..=14).map(|i| group(i, 1.0 / i as f32)).collect(),
        ..Default::default()
    };
    f.mem.phys_total = 16 << 30;
    f.mem.phys_avail = 8 << 30;
    app.load_qa_frame(Arc::new(f));
    press(&mut app, Key::F(5));
    app.agents.as_mut().unwrap().data = Some(Snapshot {
        queue: Queue::default(),
        at: 0,
    });
    app
}

fn shot(app: &mut TuiApp, w: u16, h: u16) -> String {
    let mut c = Canvas::new(w, h);
    app.render(&mut c);
    c.to_plain_text()
}

#[test]
fn responsive_agent_view_hides_private_fields_and_follows_selected_group() {
    let mut app = agent_screen();
    assert!(app.needs_sensors());
    for (w, h) in [
        (40, 12),
        (55, 18),
        (56, 19),
        (60, 18),
        (80, 24),
        (117, 20),
        (122, 21),
        (132, 38),
        (200, 50),
    ] {
        let s = shot(&mut app, w, h);
        assert!(!s.contains("SENSITIVE"));
        assert!(
            s.contains("Agents")
                && s.contains("3 slots")
                && s.contains("Standard")
                && s.contains("Tab")
        );
        if w >= 80 {
            assert!(s.contains("Tasks") && s.contains("CPU") && s.contains("Board"));
        }
    }
    press(&mut app, Key::Down);
    assert!(shot(&mut app, 80, 24).contains("0000000000000002"));
    Arc::make_mut(app.frame.as_mut().unwrap()).groups[1].cpu = 0.;
    assert!(shot(&mut app, 80, 24).contains("0000000000000002"));
    press(&mut app, Key::Char('m'));
    assert!(shot(&mut app, 80, 24).contains("000000000000000e"));
    press(&mut app, Key::Char(']'));
    assert!(shot(&mut app, 80, 24).contains("1 slot"));
    press(&mut app, Key::Char(']'));
    press(&mut app, Key::Char(']'));
    assert!(shot(&mut app, 80, 24).contains("VRAM unavailable"));
}

#[test]
fn an_idle_host_reports_zero_without_a_negative_sign() {
    let mut app = agent_screen();
    Arc::make_mut(app.frame.as_mut().unwrap()).groups.clear();
    let s = shot(&mut app, 132, 38);
    assert!(s.contains("No agent groups detected"));
    assert!(s.contains("All agents   0.00c"));
    assert!(!s.contains("-0.00c"));
}

#[test]
fn agent_view_isolates_keys_and_keeps_confirmations_legible() {
    let mut app = agent_screen();
    for key in [
        Key::Delete,
        Key::Char('K'),
        Key::Char('x'),
        Key::Char('d'),
        Key::Enter,
        Key::Char('y'),
    ] {
        press(&mut app, key);
        assert!(app.kill.is_none() && app.agents.is_some() && !app.quit);
    }
    press(&mut app, Key::F(4));
    assert!(app.setup.is_open());
    press(&mut app, Key::Esc);
    assert!(app.agents.is_some() && !app.setup.is_open());
    press(&mut app, Key::Tab);
    assert!(shot(&mut app, 40, 12).contains("Tasks"));
    press(&mut app, Key::Char('a'));
    for c in "/q a_3!;".chars() {
        press(&mut app, Key::Char(c));
    }
    assert!(shot(&mut app, 40, 12).contains("qa_3_") && !app.quit);
    press(&mut app, Key::Esc);
    app.agents.as_mut().unwrap().draft = Some(Draft::Cancel {
        task: "a".repeat(48),
        id: 1,
    });
    let prompt = shot(&mut app, 40, 12);
    let compact: String = prompt.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(compact.contains(&format!("{}?[YDelete]", "a".repeat(48))));
    // A Y or a click that comes before anyone could read the question deletes nothing. One that
    // comes after the wait would delete a task from the real queue, so the test stops short of it.
    let now = Instant::now();
    app.shown(now);
    assert!(app.answerable(now + Duration::from_millis(200)));
    let soon = now + Duration::from_millis(5);
    app.key_at(Key::Char('y'), Modifiers::default(), soon);
    let view = app.agents.as_ref().unwrap();
    assert!(view.confirming() && view.pending.is_none());
    let hit = view
        .hits
        .iter()
        .find(|h| matches!(h.1, Hit::Press(Key::Char('y'))));
    let button = hit.unwrap().0;
    app.handle_event(Event::Mouse {
        x: button.x,
        y: button.y,
        kind: MouseKind::LeftClick,
    });
    let view = app.agents.as_ref().unwrap();
    assert!(view.confirming() && view.pending.is_none());
    assert!(shot(&mut app, 35, 11).contains("Resize"));
    assert!(app.agents.as_ref().unwrap().draft.is_none());
    press(&mut app, Key::Char(' '));
    press(&mut app, Key::Char('a'));
    assert!(app.agents.as_ref().unwrap().draft.is_none());
    press(&mut app, Key::Esc);
    assert!(app.agents.is_none() && !app.quit && app.kill.is_none());
}
