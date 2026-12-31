use super::*;

const DOWN: &str = "workbench.action.splitEditorDown";
const RIGHT: &str = "workbench.action.splitEditorRight";
const TOGGLE: &str = "workbench.action.toggleEditorGroupLayout";

fn point(ctx: &Context, state: &mut VsrAppState, width: f32, pos: Pos2) {
    frame(ctx, state, width, vec![Event::PointerMoved(pos)]);
    for down in [true, false] {
        frame(ctx, state, width, vec![press(pos, down)]);
    }
}

#[test]
fn split_down_keeps_focus_selection_and_undo_when_rotating_and_joining() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    for id in [DOWN, RIGHT, TOGGLE] {
        assert!(vsr_core::find_command(id).is_some());
        execute_command(&mut state, &ctx, id);
        assert!(!state.split_editor);
    }
    let mac = cfg!(target_os = "macos");
    let shortcut = KeyEventSpec::new(
        vsr_config::Modifiers { alt: true, shift: !mac, meta: mac, ctrl: false },
        "0",
    );
    for active in [true, false] {
        let keys = ContextKeys::new().with_bool("editorTextFocus", active);
        let found =
            state.keybindings.match_chords_with_context(std::slice::from_ref(&shortcut), &keys);
        assert_eq!(found.map(|id| id.as_str()), active.then_some(TOGGLE));
    }
    let lower = state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("below");
    execute_command(&mut state, &ctx, TOGGLE);
    assert!(!state.split_editor);
    execute_command(&mut state, &ctx, DOWN);
    assert_eq!(state.split_tabs(), Some([lower, lower]));
    assert!(state.right_pane_active && state.editor_focused);
    execute_command(&mut state, &ctx, "workbench.action.focusFirstEditorGroup");
    let upper = state.new_untitled_tab();
    let selection = vsr_editor::Cursor::selection(0, 3);
    let doc = state.active_doc_mut().unwrap();
    doc.insert_text("top 🦀");
    doc.cursors = vec![selection];
    let pair = Some([upper, lower]);
    // Both rows still fit in a window too narrow for columns.
    frame(&ctx, &mut state, 298., vec![]);
    point(&ctx, &mut state, 298., pos2(210., 343.));
    assert_eq!(state.active_tab, Some(lower));
    assert!(state.right_pane_active);
    frame(&ctx, &mut state, 298., vec![Event::Text("!".into())]);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "below!");
    for id in [DOWN, TOGGLE, DOWN, RIGHT] {
        execute_command(&mut state, &ctx, id);
        assert_eq!(state.split_layout.stacked, id == DOWN);
        assert_eq!(state.split_tabs(), pair);
        assert_eq!(state.active_tab, Some(lower));
    }
    execute_command(&mut state, &ctx, "workbench.action.focusFirstEditorGroup");
    assert_eq!(state.active_doc().unwrap().primary_cursor(), selection);
    execute_command(&mut state, &ctx, TOGGLE);
    assert!(state.split_layout.stacked);
    assert!(!state.right_pane_active);
    assert_eq!(state.active_doc().unwrap().primary_cursor(), selection);
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600., 202.))),
        events: vec![Event::Text("new".into())],
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| show(&mut state, ui));
    });
    assert_eq!(state.active_doc().unwrap().buffer.text(), "new 🦀");
    assert_eq!(state.split_tabs(), pair);
    assert!(state.active_doc_mut().unwrap().undo());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "top 🦀");
    execute_command(&mut state, &ctx, "workbench.action.focusSecondEditorGroup");
    assert_eq!(state.active_tab, Some(lower));
    execute_command(&mut state, &ctx, "workbench.action.joinAllGroups");
    assert_eq!(state.active_doc().unwrap().buffer.text(), "below!");
    assert_eq!(state.split_layout, SplitLayout::default());
    assert_eq!(state.tabs.len(), 2);
    assert!(!state.split_editor);
    Ok(())
}

#[test]
fn split_down_drag_resizes_the_actual_drop_target_without_moving_the_caret() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let bottom = state.new_untitled_tab();
    let doc = state.active_doc_mut().unwrap();
    doc.insert_text("draft");
    let selection = vsr_editor::Cursor::selection(0, 5);
    doc.cursors = vec![selection];
    let top = state.new_untitled_tab();
    let target = pos2(515., 550.);
    let preview = drag_first_tab(&ctx, &mut state, target).unwrap();
    assert!(preview.width() > 900. && preview.height() < 300.);
    frame(&ctx, &mut state, 1000., vec![press(target, false)]);
    assert_eq!(state.split_tabs(), Some([top, bottom]));
    assert!(state.split_layout.stacked && state.right_pane_active);
    let divider = preview.center_top() - vec2(0., 2.5);
    let end = pos2(divider.x, 206.);
    for event in [
        Event::PointerMoved(divider),
        press(divider, true),
        Event::PointerMoved(end),
        press(end, false),
    ] {
        frame(&ctx, &mut state, 1000., vec![event]);
    }
    assert!((280..=310).contains(&state.split_layout.first), "{:?}", state.split_layout);
    assert_eq!(state.active_tab, Some(bottom));
    assert_eq!(state.active_doc().unwrap().primary_cursor(), selection);
    let pos = pos2(440., 243.);
    let resized = drag_first_tab(&ctx, &mut state, pos).unwrap();
    assert!((resized.top() - end.y).abs() <= 4.);
    frame(&ctx, &mut state, 1000., vec![press(pos, false)]);
    assert_eq!(state.split_tabs(), Some([top, bottom]));
    execute_command(&mut state, &ctx, TOGGLE);
    let width = drag_first_tab(&ctx, &mut state, pos).unwrap().width();
    assert!(width > 650. && width < 730.);
    frame(&ctx, &mut state, 1000., vec![press(pos, false)]);
    assert_eq!(state.active_doc().unwrap().primary_cursor(), selection);
    Ok(())
}

#[test]
fn split_divider_handles_a_first_drag_with_batched_move_and_release() -> anyhow::Result<()> {
    for direction in [DOWN, RIGHT] {
        let dir = tempfile::tempdir()?;
        let (ctx, mut state) = window(dir.path())?;
        state.new_untitled_tab();
        execute_command(&mut state, &ctx, direction);
        let frame = |state: &mut VsrAppState, events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000., 600.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    groups::resize(state, ui, ui.max_rect()).unwrap();
                });
            });
        };
        let start = pos2(500., 300.);
        let end = if direction == DOWN { pos2(500., 211.) } else { pos2(350., 300.) };
        frame(&mut state, vec![]);
        frame(&mut state, vec![Event::PointerMoved(start), press(start, true)]);
        assert_eq!(state.split_layout.first, 500);
        frame(&mut state, vec![Event::PointerMoved(end), press(end, false)]);
        let resized = state.split_layout.first;
        assert!((345..=355).contains(&resized), "{direction}: {resized}");
        for expected in [resized, 500] {
            frame(&mut state, vec![press(end, true)]);
            frame(&mut state, vec![press(end, false)]);
            assert_eq!(state.split_layout.first, expected);
        }
        assert!(state.right_pane_active);
    }
    Ok(())
}

#[test]
fn split_drop_predicts_moving_markdown_preview_and_refuses_a_hidden_group() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let draft = state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("draft");
    let path = dir.path().join("notes.md");
    fs::write(&path, "# Markdown")?;
    let source = state.open_file(&path).unwrap();
    execute_command(&mut state, &ctx, "markdown.showPreviewToSide");
    let draw = |state: &mut VsrAppState, height, event| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(650., height))),
            events: vec![event],
            ..Default::default()
        };
        let mut area = Rect::NOTHING;
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                area = ui.available_rect_before_wrap();
                area.min.y += TAB_BAR_HEIGHT;
                show(state, ui);
            });
        });
        let fill = state.palette.accent.gamma_multiply(0.24);
        let preview = output.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.fill == fill => Some(r.rect),
            _ => None,
        });
        (area, preview)
    };
    let start = pos2(35., 24.);
    let target = pos2(338., 95.);
    for height in [171., 600.] {
        draw(&mut state, height, Event::PointerMoved(start));
        draw(&mut state, height, press(start, true));
        let (area, painted) = draw(&mut state, height, Event::PointerMoved(target));
        assert_eq!(state.dragged_tab_id, Some(draft));
        let (before, _) = side::layout(area, false);
        let (after, _) = side::layout(area, true);
        assert!(matches!(groups::drop_target(before, target, None), Some((true, _, _))));
        let planned = groups::drop_target(after, target, Some(SplitLayout::default()));
        assert_eq!(painted, planned.map(|(_, rect, _)| rect));
        draw(&mut state, height, press(target, false));
        assert_eq!(state.dragged_tab_id, None);
        if height < 200. {
            assert!(painted.is_none());
            assert!(!state.split_editor);
            assert_eq!(state.active_tab, Some(source));
        } else {
            assert!(painted.is_some());
            assert_eq!(state.split_tabs(), Some([source, draft]));
            assert!(state.right_pane_active);
            draw(&mut state, height, Event::Text("!".into()));
            assert_eq!(state.active_doc().unwrap().buffer.text(), "draft!");
        }
    }
    Ok(())
}

#[test]
fn split_down_excludes_preview_and_modals_from_group_focus() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let path = dir.path().join("notes.md");
    fs::write(&path, "# Markdown")?;
    let markdown = state.open_file(&path).unwrap();
    execute_command(&mut state, &ctx, DOWN);
    execute_command(&mut state, &ctx, "markdown.showPreviewToSide");
    let other = state.new_untitled_tab();
    let output = render(&ctx, &mut state, 650., vec![]);
    assert!(visible(&output, "Preview: notes.md").unwrap().x > 325.);
    point(&ctx, &mut state, 650., pos2(520., 395.));
    frame(&ctx, &mut state, 650., vec![Event::Text("ignored".into())]);
    assert!(side::focused(&state));
    assert_eq!(state.active_tab, Some(other));
    assert!(state.active_doc().unwrap().buffer.text().is_empty());
    state.overlay = Overlay::CommandPalette;
    point(&ctx, &mut state, 650., pos2(210., 145.));
    assert_eq!(state.active_tab, Some(other));
    state.overlay = Overlay::None;
    point(&ctx, &mut state, 650., pos2(210., 145.));
    assert_eq!(state.active_tab, Some(markdown));
    assert!(state.editor_focused && !side::focused(&state));
    assert_eq!(state.split_tabs(), Some([markdown, other]));
    Ok(())
}
