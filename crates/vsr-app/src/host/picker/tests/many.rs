use super::*;
use serde_json::json;

fn request(count: usize) -> serde_json::Value {
    let rows = (0..count)
        .map(|i| {
            json!({"label":if i == 0 { "First\u{202e}" } else { "Same" },
            "description":"", "detail":"", "picked":i == 0})
        })
        .collect::<Vec<_>>();
    json!({"id":1, "title":"", "placeholder":"", "descriptions":false, "details":false,
        "many":true, "items":rows})
}

fn dialog(count: usize) -> Dialog {
    let request: Request = serde_json::from_value(request(count)).unwrap();
    request.validate().unwrap();
    Dialog {
        seq: 1,
        id: Id::new("multi-pick"),
        opened: None,
        request,
        source: "Fixture · cmd".into(),
        path: "Trusted folder".into(),
        query: String::new(),
        selected: 0,
        first: true,
        restore_filter: false,
        input_rejected: false,
    }
}

fn indices(dialog: &Dialog) -> Vec<usize> {
    let Request::Pick(pick) = &dialog.request else { panic!("expected Quick Pick") };
    pick.indices()
}

fn toggle() -> Vec<Event> {
    let mut keys = tap(Key::Space);
    for event in &mut keys {
        if let Event::Key { modifiers, .. } = event {
            modifiers.ctrl = true;
            modifiers.command = true;
        }
    }
    keys
}

#[test]
fn multi_pick_rejects_malformed_and_oversized_requests() {
    let valid = |value| {
        serde_json::from_value::<Request>(value).is_ok_and(|request| request.validate().is_ok())
    };
    assert!(valid(request(128)));
    assert!(!valid(request(129)));
    assert!(!valid(request(0)));
    for value in [json!("true"), json!(false), json!(null)] {
        let mut malformed = request(1);
        malformed["many"] = value;
        assert!(!valid(malformed));
    }
    for (field, value) in
        [("picked", json!(1)), ("command", json!("run")), ("label", json!(" ".repeat(20)))]
    {
        let mut malformed = request(1);
        malformed["items"][0][field] = value;
        assert!(!valid(malformed));
    }
}

fn draw(
    ctx: &Context,
    dialog: &mut Dialog,
    events: Vec<Event>,
) -> (egui::FullOutput, Option<Action>) {
    let mut action = None;
    let output = frame(ctx, events, |ctx| {
        if action.is_none() {
            action = dialog.draw(ctx);
        }
    });
    (output, action)
}

fn center(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
    output
        .shapes
        .iter()
        .find_map(|s| {
            let egui::Shape::Text(t) = &s.shape else { return None };
            let pos = t.visual_bounding_rect().center();
            (s.clip_rect.contains(pos) && t.galley.text() == label).then_some(pos)
        })
        .unwrap_or_else(|| panic!("missing {label}"))
}

#[test]
fn multi_pick_filters_without_losing_checks_or_confusing_duplicate_labels() {
    let ctx = Context::default();
    let mut d = dialog(3);
    assert!(draw(&ctx, &mut d, tap(Key::Enter)).1.is_none());
    draw(&ctx, &mut d, vec![]);
    let output = draw(&ctx, &mut d, vec![]).0;
    center(&output, r"1  First\u{202e}");
    assert_eq!(indices(&d), [0]);
    draw(&ctx, &mut d, vec![Event::Text("Same".into())]);
    draw(&ctx, &mut d, tap(Key::ArrowDown));
    let mut events = toggle();
    events.insert(1, Event::Text(" ".into()));
    assert!(draw(&ctx, &mut d, events).1.is_none());
    assert_eq!(d.query, "Same");
    assert_eq!(indices(&d), [0, 2]);
    let output = draw(&ctx, &mut d, vec![]).0;
    center(&output, "2 selected · 1 hidden");
    let click = |d: &mut Dialog, pos| {
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        assert!(draw(&ctx, d, vec![Event::PointerMoved(pos), button(true)]).1.is_none());
        draw(&ctx, d, vec![button(false)]).1
    };
    assert!(click(&mut d, center(&output, "2  Same")).is_none());
    assert_eq!(indices(&d), [0, 1, 2]);
    let output = draw(&ctx, &mut d, vec![Event::Text(" ".into())]).0;
    assert_eq!(d.query, "Same ");
    center(&output, "No matches");
    center(&output, "3 selected · 3 hidden");
    draw(&ctx, &mut d, toggle());
    assert_eq!(indices(&d), [0, 1, 2]);
    assert!(matches!(click(&mut d, center(&output, "OK")), Some(Action::Submit)));
}

#[test]
fn multi_pick_keeps_batched_navigation_and_toggles_in_order() {
    let ctx = Context::default();
    let mut d = dialog(5);
    draw(&ctx, &mut d, vec![]);
    draw(&ctx, &mut d, vec![]);
    draw(&ctx, &mut d, vec![Event::Text("Same".into())]);
    let moves = [tap(Key::ArrowDown), tap(Key::ArrowUp)].concat();
    assert!(draw(&ctx, &mut d, moves).1.is_none());
    assert_eq!(d.selected, 0);
    draw(&ctx, &mut d, toggle());
    assert_eq!(indices(&d), [0, 1]);
    let moves = [tap(Key::ArrowDown), tap(Key::ArrowDown)].concat();
    draw(&ctx, &mut d, moves);
    assert_eq!(d.selected, 2);
    let keys = [toggle(), tap(Key::ArrowDown), toggle()].concat();
    assert!(draw(&ctx, &mut d, keys).1.is_none());
    assert_eq!(indices(&d), [0, 1, 3, 4]);
    assert!(matches!(draw(&ctx, &mut d, tap(Key::Enter)).1, Some(Action::Submit)));
}

#[test]
fn multi_pick_does_not_send_or_toggle_between_ime_preedit_and_commit() {
    let ctx = Context::default();
    let mut d = dialog(3);
    draw(&ctx, &mut d, vec![]);
    draw(&ctx, &mut d, vec![]);
    let composing =
        vec![Event::Ime(egui::ImeEvent::Enabled), Event::Ime(egui::ImeEvent::Preedit("Sa".into()))];
    draw(&ctx, &mut d, composing);
    draw(&ctx, &mut d, vec![]);
    assert!(draw(&ctx, &mut d, tap(Key::Enter)).1.is_none());
    draw(&ctx, &mut d, toggle());
    assert_eq!(indices(&d), [0]);
    let commit = vec![Event::Ime(egui::ImeEvent::Commit("Same".into()))];
    assert!(draw(&ctx, &mut d, commit).1.is_none());
    assert!(matches!(draw(&ctx, &mut d, tap(Key::Enter)).1, Some(Action::Submit)));
}

#[test]
fn multi_pick_ignores_ime_and_held_enter_and_keeps_actions_in_view() {
    let ctx = Context::default();
    let mut d = dialog(128);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(176., 364.));
    let mut render = |events| {
        let mut action = None;
        let output = ctx.run(
            egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
            |ctx| {
                if action.is_none() {
                    action = d.draw(ctx);
                }
            },
        );
        (output, action)
    };
    let mut enter = tap(Key::Enter);
    let release = enter.pop().unwrap();
    assert!(render(enter.clone()).1.is_none());
    render(vec![]);
    let (output, action) = render(enter);
    assert!(action.is_none());
    for label in ["OK", "Cancel", "Stop"] {
        assert!(screen.contains(center(&output, label)));
    }
    render(vec![release]);
    let mut ime = vec![Event::Ime(egui::ImeEvent::Commit("abc".into()))];
    ime.extend(tap(Key::Enter));
    assert!(render(ime).1.is_none());
    let (output, _) = render(vec![Event::Text("q".into())]);
    assert!(screen.contains(center(&output, "1 (1 hidden)")));
    assert!(matches!(render(tap(Key::Escape)).1, Some(Action::Cancel)));
}

#[test]
fn multi_pick_live_node_preserves_identity_order_empty_cancel_and_stale_target() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut state = start(&dir, &ctx)?;
    let send = |state: &mut VsrAppState, events| {
        frame(&ctx, events, |ctx| crate::ui::overlays::show(state, ctx));
    };
    host::execute(&mut state, "fixture.many");
    wait_dialog(&mut state, &ctx);
    for events in [
        vec![Event::Text("z".into())],
        toggle(),
        tap(Key::Backspace),
        vec![Event::Text("w".into())],
        toggle(),
        tap(Key::Enter),
    ] {
        send(&mut state, events);
    }
    wait_dialog(&mut state, &ctx);
    for events in [
        tap(Key::ArrowDown),
        tap(Key::ArrowDown),
        toggle(),
        tap(Key::ArrowUp),
        tap(Key::ArrowUp),
        toggle(),
        tap(Key::Enter),
    ] {
        send(&mut state, events);
    }
    for _ in 0..2 {
        wait_dialog(&mut state, &ctx);
        send(&mut state, tap(Key::Enter));
    }
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "first:second draft");
    assert!(state.active_doc_mut().unwrap().undo());
    host::execute(&mut state, "fixture.many");
    wait_dialog(&mut state, &ctx);
    send(&mut state, tap(Key::Escape));
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "many cancelled");
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    host::execute(&mut state, "fixture.many");
    wait_dialog(&mut state, &ctx);
    state.active_doc_mut().unwrap().select_all();
    send(&mut state, tap(Key::Enter));
    assert!(state.host.process.is_none() && !waiting(&state));
    assert!(answer(&mut state, Action::Submit).is_err());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    Ok(())
}
