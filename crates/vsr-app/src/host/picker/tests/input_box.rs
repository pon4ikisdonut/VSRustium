use super::*;

#[test]
fn input_box_validates_frames_and_never_accepts_a_password_or_mixed_request() {
    use serde_json::json;
    let request =
        json!({"id":4, "title":"", "prompt":"Name", "placeholder":"","value":"雪".repeat(256)});
    let valid = |value| {
        serde_json::from_value::<Request>(value).is_ok_and(|request| request.validate().is_ok())
    };
    assert!(valid(request.clone()));
    for (field, bad) in [
        ("id", json!(5)),
        ("prompt", json!("x".repeat(513))),
        ("value", json!("a\nb")),
        ("value", json!("a\u{202e}b")),
        ("value", json!("x".repeat(257))),
        ("password", json!(true)),
        ("validateInput", json!("callback")),
        ("items", json!([])),
    ] {
        let mut changed = request.clone();
        changed[field] = bad;
        assert!(!valid(changed), "{field}");
    }
}

#[test]
fn input_box_renders_source_escapes_prompt_and_rejects_bad_paste_before_enter() {
    let ctx = Context::default();
    let mut dialog = Dialog {
        seq: 1,
        id: Id::new("input-test"),
        opened: None,
        request: Request::Input(Input {
            id: 1,
            title: "Title\u{202e}".into(),
            prompt: "Line\nbreak".into(),
            placeholder: "Value".into(),
            value: String::new(),
        }),
        source: "fixture.input".into(),
        path: "Trusted folder".into(),
        query: "old".into(),
        selected: 0,
        first: true,
        restore_filter: false,
        input_rejected: false,
    };
    let mut draw = |events| {
        let mut action = None;
        let output = frame(&ctx, events, |ctx| {
            if action.is_none() {
                action = dialog.draw(ctx);
            }
        });
        (output, action, dialog.query.clone())
    };
    assert!(draw(tap(Key::Enter)).1.is_none());
    let (rendered, _, _) = draw(vec![]);
    let mut labels = String::new();
    for shape in rendered.shapes {
        if let egui::Shape::Text(t) = shape.shape {
            if shape.clip_rect.contains(t.visual_bounding_rect().center()) {
                labels.push_str(t.galley.text());
            }
        }
    }
    for expected in [
        "fixture.input",
        "Trusted folder",
        r"Title\u{202e}",
        r"Line\u{a}break",
        "secrets",
        "Send",
        "Cancel",
    ] {
        assert!(labels.contains(expected), "{expected} in {labels:?}");
    }
    for invalid in ["a\nb".into(), "x".repeat(257), "\u{202e}".into()] {
        let (_, action, value) = draw(vec![Event::Paste(invalid)]);
        assert!(action.is_none());
        assert_eq!(value, "old");
        assert!(draw(tap(Key::Enter)).1.is_none());
    }
    let (_, action, value) = draw(vec![Event::Text("雪".into())]);
    assert!(action.is_none());
    assert_eq!(value, "雪");
    assert!(matches!(draw(tap(Key::Enter)).1, Some(Action::Submit)));
}

#[test]
fn input_box_live_node_shares_quota_preserves_unicode_and_distinguishes_empty_from_cancel(
) -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut state = start(&dir, &ctx)?;
    host::execute(&mut state, "fixture.input");
    for number in 1..=4 {
        wait_dialog(&mut state, &ctx);
        let command = state.host.picker.as_ref().unwrap();
        let dialog = command.dialog.as_ref().unwrap();
        assert_eq!(command.count, number);
        assert_eq!(matches!(dialog.request, Request::Pick(_)), number == 2);
        assert!(ctx.memory(|m| m.has_focus(dialog.id.with("filter"))));
        if number == 1 {
            assert_eq!(dialog.query, "old");
            let _ = frame(&ctx, vec![Event::Text("  雪Ω  ".into())], |ctx| {
                crate::ui::overlays::show(&mut state, ctx)
            });
        }
        assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
        let _ = frame(&ctx, tap(Key::Enter), |ctx| crate::ui::overlays::show(&mut state, ctx));
        assert_eq!(state.overlay, Overlay::None);
    }
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "  雪Ω  draft");
    assert!(state.active_doc_mut().unwrap().undo());
    host::execute(&mut state, "fixture.input");
    wait_dialog(&mut state, &ctx);
    let _ = frame(&ctx, tap(Key::Escape), |ctx| crate::ui::overlays::show(&mut state, ctx));
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "input cancelled");
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    Ok(())
}

#[test]
fn input_box_live_node_drops_unsubmitted_text_after_timeout_or_editor_change() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    for expired in [false, true] {
        let dir = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut state = start(&dir, &ctx)?;
        host::execute(&mut state, "fixture.input");
        wait_dialog(&mut state, &ctx);
        if expired {
            let dialog = state.host.picker.as_mut().unwrap().dialog.as_mut().unwrap();
            *dialog.opened.as_mut().unwrap() -= WAIT;
        } else {
            state.active_doc_mut().unwrap().select_all();
        }
        let _ = frame(&ctx, tap(Key::Enter), |ctx| crate::ui::overlays::show(&mut state, ctx));
        assert!(state.host.process.is_none() && !waiting(&state));
        assert_eq!(state.overlay, Overlay::None);
        assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    }
    Ok(())
}
