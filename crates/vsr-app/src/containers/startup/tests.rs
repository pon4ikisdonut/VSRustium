use super::*;
use crate::containers::{self, inventory::Container, Action};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const START: &str = "2026-04-03T02:01:00.001234567Z";
const FINISH: &str = "2026-04-03T02:01:05Z";
const NEVER: &str = "0001-01-01T00:00:00Z";

fn target(root: &Path) -> Target {
    Target {
        root: root.into(),
        config: Config {
            path: root.join(".devcontainer.json"),
            hash: [9; 32],
            docker: Some(std::env::current_exe().unwrap()),
            cli: None,
            language: Err("No source mount".into()),
        },
        id: "a".repeat(64),
        listed: "exited".into(),
    }
}

fn response(target: &Target) -> Value {
    json!({
        "id": target.id, "folder": inventory::labels(&target.root)[0],
        "config": inventory::labels(&target.config.path)[0], "state": "exited",
        "pid": 0, "started": START, "finished": FINISH, "exit": 137, "oom": true,
        "health": "unhealthy", "error": false, "restarts": 3,
    })
}

fn snapshot(target: &Target) -> Snapshot {
    Snapshot {
        endpoint: "unix:///var/run/docker.sock".into(),
        socket: (4, 8),
        info: target.parse(response(target).to_string().as_bytes()).unwrap(),
    }
}

fn panel(target: &Target, session: &Weak<()>) -> Box<Panel> {
    Box::new(Panel {
        target: target.clone(),
        session: session.clone(),
        snapshot: snapshot(target),
        logs: None,
        checked: Instant::now(),
    })
}

#[test]
fn startup_uses_full_identity_exact_labels_and_only_the_current_run() {
    let mut t = target(Path::new("root with spaces; Я"));
    let snap = snapshot(&t);
    assert!(snap.info.can_read() && snap.info.oom && snap.info.exit == 137);
    assert!(
        !FORMAT.contains(".Env")
            && !FORMAT.contains(".Log")
            && !FORMAT.contains("json .State.Error")
    );
    let docker = t.config.docker().unwrap();
    let command = logs::command(docker, &snap, false).unwrap();
    let args: Vec<_> = command.as_std().get_args().map(|s| s.to_str().unwrap()).collect();
    assert_eq!(
        args,
        [
            "--host",
            &snap.endpoint,
            "container",
            "logs",
            "--timestamps",
            "--tail",
            "80",
            "--since",
            START,
            &t.id
        ]
    );
    for (field, invalid) in [
        ("state", json!("running")),
        ("id", json!("b".repeat(64))),
        ("folder", json!("other")),
        ("config", json!("")),
        ("pid", json!(1)),
        ("started", json!("--follow")),
        ("finished", json!("yesterday")),
        ("exit", json!("0")),
        ("health", json!("healthy\nimpostor")),
        ("extra", json!(true)),
    ] {
        let mut data = response(&t);
        data[field] = invalid;
        assert!(t.parse(data.to_string().as_bytes()).is_err(), "{field}");
    }
    let mut data = response(&t);
    data["started"] = json!("0001-01-01T00:00:00.000000000Z");
    assert!(!t.parse(data.to_string().as_bytes()).unwrap().can_read());
    t.listed = "created".into();
    data["state"] = json!("created");
    data["started"] = json!(NEVER);
    let mut never = snap;
    never.info = t.parse(data.to_string().as_bytes()).unwrap();
    assert!(logs::command(docker, &never, false).is_err());
    t.listed = "running".into();
    data["state"] = json!("running");
    data["pid"] = json!(45);
    assert!(t.parse(data.to_string().as_bytes()).is_err());
    data["started"] = json!(START);
    data["finished"] = json!(NEVER);
    data["health"] = json!("none");
    assert!(FORMAT.contains(r#"with index .State "Health""#));
    assert!(t.parse(data.to_string().as_bytes()).unwrap().can_read());
}

#[test]
fn startup_only_explicit_lookback_labels_early_entries_and_never_extends_beyond_one_second() {
    let t = target(Path::new("root"));
    let snap = snapshot(&t);
    let command = logs::command(t.config.docker().unwrap(), &snap, true).unwrap();
    let args: Vec<_> = command.as_std().get_args().map(|s| s.to_str().unwrap()).collect();
    assert_eq!(args[args.len() - 2], "2026-04-03T02:00:59.001234567Z");
    let lines = format!("2026-04-03T02:00:59.001234567Z first\n2026-04-03T02:01:00.001234566Z early\n{START} current\n");
    assert!(logs::parse(START, false, lines.as_bytes(), &[]).is_err());
    let rows = logs::parse(START, true, lines.as_bytes(), &[]).unwrap();
    assert!(rows[0].starts_with("[before start] ") && rows[0].ends_with("first"));
    assert!(rows[1].starts_with("[before start] ") && rows[1].ends_with("early"));
    assert!(!rows[2].contains("before start") && rows[2].ends_with("current"));
    assert!(logs::parse(START, true, b"2026-04-03T02:00:59.001234566Z too old", &[]).is_err());
}

#[test]
fn startup_combines_streams_safely_and_refuses_previous_or_unbounded_output() {
    let out = format!("{FINISH} hi \x1b[31m雪\x1b[0m\x1b]52;c;private\x07!\u{202e}\r\n");
    let err = format!("{START} \x1b]8;;https://private\x1b\\error\x1b]8;;\x1b\\\u{9b}0m\n");
    let rows = logs::parse(START, false, out.as_bytes(), err.as_bytes()).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].ends_with("err  error"));
    assert!(rows[1].ends_with(r"out  hi 雪!\u{202e}"));
    assert!(rows.iter().all(|s| !s.contains(char::is_control) && !s.contains("private")));
    assert!(logs::parse(START, false, &[], &[]).unwrap().is_empty());
    for bad in [
        "warning: private",
        "2026-04-03T02:01:00.001234566Z private",
        "2026-04-03T02:01:01Z \x1b]52;c;private",
        "2026-04-03T02:01:01Z \x1b[",
    ] {
        assert!(!logs::parse(START, false, bad.as_bytes(), &[]).unwrap_err().contains("private"));
    }
    assert!(logs::parse(START, false, &[], &vec![b'x'; logs::LIMIT as usize + 1]).is_err());
    assert!(logs::parse(START, false, b"\xff", &[]).is_err());
    let many: String = (0..100).map(|i| format!("{START} line {i}\n")).collect();
    let rows = logs::parse(START, false, many.as_bytes(), &[]).unwrap();
    assert_eq!(rows.len(), 80);
    assert!(rows[0].ends_with("line 20") && rows[79].ends_with("line 99"));
    let long = format!("{START} {}", "🌍".repeat(800));
    let shortened = logs::parse(START, false, long.as_bytes(), &[]).unwrap();
    assert!(shortened[0].ends_with('…'));
    assert_eq!(shortened[0].matches('🌍').count(), 512);
}

#[test]
fn startup_detects_restart_even_with_same_pid_and_drops_other_daemons_and_expired_snapshots() {
    let t = target(Path::new("project"));
    let session = Arc::new(());
    let mut p = panel(&t, &Arc::downgrade(&session));
    assert!(p.verify(&snapshot(&t)).is_ok());
    let mut newer = snapshot(&t);
    newer.info.started = "2026-04-03T02:01:01Z".into();
    assert!(p.verify(&newer).is_err());
    let mut replaced = snapshot(&t);
    replaced.socket.1 += 1;
    assert!(p.verify(&replaced).is_err());
    let mut moved = snapshot(&t);
    moved.endpoint.push_str("-other");
    assert!(p.verify(&moved).is_err());
    p.checked -= TTL;
    assert!(p.verify(&snapshot(&t)).is_err());
    p.checked = Instant::now();
    drop(session);
    assert!(p.verify(&snapshot(&t)).is_err());
}

#[test]
fn startup_requires_visible_trusted_selection_and_never_resurrects_late_logs() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.workspace_root = Some(root.into());
    state.overlay = Overlay::Containers;
    let t = target(root);
    let session = state.git.session();
    let ctx = Context::default();
    let list = || {
        vec![Container {
            id: t.id.clone(),
            name: "example".into(),
            image: "image".into(),
            state: t.listed.clone(),
            status: "Exited".into(),
        }]
    };
    let mut d = Dialog { config: Some(t.config.clone()), ..Default::default() };
    d.set_list(list(), None);
    d.inspect_startup(&state, &ctx, root, Step::Inspect);
    assert!(d.job.is_none());
    d.trust = true;
    d.inspect_startup(&state, &ctx, root, Step::Logs);
    assert!(d.job.is_none(), "Logs require a checked startup snapshot");
    d.receive_startup(&state, root, panel(&t, &session));
    assert!(d.startup.is_some());
    d.set_list(list(), None);
    assert!(d.startup.is_none());
    d.confirm = Some(Action::Stop);
    assert!(d.startup_target(&state, root).is_err());
    d.confirm = None;
    d.selected = Some("b".repeat(64));
    d.receive_startup(&state, root, panel(&t, &session));
    assert!(d.startup.is_none());
    d.selected = Some(t.id.clone());
    d.config.as_mut().unwrap().hash = [0; 32];
    d.receive_startup(&state, root, panel(&t, &session));
    assert!(d.startup.is_none());
    d.config = Some(t.config.clone());
    let (tx, rx) = oneshot::channel();
    let mut late = panel(&t, &session);
    late.logs = Some(Ok(vec!["private".into()]));
    assert!(tx.send(Ok(Reply::Startup(late))).is_ok());
    d.job = Some(rx);
    d.trust = false;
    d.poll(&mut state, &ctx, root);
    assert!(d.startup.is_none() && !d.error.as_deref().unwrap().contains("private"));
    d.trust = true;
    state.workspace_root = Some(root.join("other"));
    d.receive_startup(&state, root, panel(&t, &session));
    assert!(d.startup.is_none());
    state.workspace_root = Some(root.into());
    d.receive_startup(&state, root, panel(&t, &Weak::new()));
    assert!(d.startup.is_none());
    let (tx, rx) = oneshot::channel();
    d.job = Some(rx);
    let stored = Arc::new(Mutex::new(d));
    let id = egui::Id::new("dev-test");
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::new("active-dev-container"), Some(id));
        data.insert_temp(id, stored.clone());
    });
    containers::dismiss(&ctx);
    assert!(!stored.lock().unwrap().trust);
    assert!(tx.send(Ok(Reply::Startup(panel(&t, &session)))).is_err());
    assert!(state.terminal_manager.is_empty() && state.container_shell.is_none());
    Ok(())
}

#[test]
fn startup_privacy_notice_precedes_explicit_log_click_and_no_background_refresh() {
    let ctx = Context::default();
    let owner = Arc::new(());
    let mut p = panel(&target(Path::new("project")), &Arc::downgrade(&owner));
    let frame = |p: &Panel, events| {
        let mut intent = None;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(440., 670.))),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| intent = p.show(ui));
        });
        (output, intent)
    };
    let visible = |out: &egui::FullOutput, needle: &str| {
        out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t)
                if t.galley.text().contains(needle)
                    && s.clip_rect.contains(t.visual_bounding_rect().center()) =>
            {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
    };
    let (out, intent) = frame(&p, vec![]);
    assert!(matches!(intent, Some(Intent::None)));
    assert!(visible(&out, "Exit code 137").is_some());
    let warning = visible(&out, "Logs may reveal secrets").unwrap();
    assert!(visible(&out, "Include 1 Second Before Start").is_none());
    let pos = visible(&out, "Show Recent Logs").unwrap();
    assert!(warning.y < pos.y);
    let click = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = frame(&p, vec![egui::Event::PointerMoved(pos)]);
    let _ = frame(&p, vec![click(true)]);
    let (_, intent) = frame(&p, vec![click(false)]);
    assert!(matches!(intent, Some(Intent::Startup(Step::Logs))));
    assert!(p.logs.is_none());
    p.logs = Some(Ok(vec!["sample row".into()]));
    let (out, intent) = frame(&p, vec![]);
    assert!(visible(&out, "sample row").is_some());
    assert!(matches!(intent, Some(Intent::None)));
    let pos = visible(&out, "Include 1 Second Before Start").unwrap();
    assert!(visible(&out, "previous run").unwrap().y < pos.y);
    let _ = frame(&p, vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        let (_, intent) = frame(
            &p,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        if !pressed {
            assert!(matches!(intent, Some(Intent::Startup(Step::Earlier))));
        }
    }
    assert!(!out
        .platform_output
        .commands
        .iter()
        .any(|c| matches!(c, egui::OutputCommand::CopyText(_))));
}
