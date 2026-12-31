use super::*;
use egui::{Color32, Shape};

fn view(app: &VsrApp, ctx: &Context) -> ExplorerView {
    ctx.data(|d| d.get_temp::<ExplorerView>(explorer_id(&app.state))).unwrap()
}

#[test]
fn explorer_tab_visits_headers_and_returns_to_the_same_tree_row() -> anyhow::Result<()> {
    use Key::*;
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    let send = |app: &mut VsrApp, events| batch_at(app, &ctx, pos2(820., 610.), events);
    send(&mut app, vec![key(E), key(End)]);
    send(&mut app, vec![key(Tab)]);
    assert_eq!(focus(&app.state, &ctx).map(|f| f.part), Some(Part::Outline));
    assert!(!explorer_focused(&app.state, &ctx));
    send(&mut app, vec![key(ArrowRight), key(ArrowRight)]);
    assert!(view(&app, &ctx).outline);
    send(&mut app, vec![key(ArrowDown), key(Enter)]);
    assert!(view(&app, &ctx).timeline);
    send(&mut app, vec![key(ArrowLeft), key(ArrowUp), key(Space), Event::Text(" ".into())]);
    let v = view(&app, &ctx);
    assert!(!v.timeline && !v.outline);
    send(&mut app, vec![key(ArrowUp), key(ArrowLeft)]);
    assert!(view(&app, &ctx).collapsed);
    send(&mut app, vec![key(ArrowRight)]);
    send(&mut app, vec![key(Tab)]);
    assert!(explorer_focused(&app.state, &ctx));
    assert_eq!(selected(&app, &ctx), Some(root.join("z.txt")));
    assert!(app.state.active_doc().unwrap().buffer.is_empty());
    let mut back = key(Tab);
    if let Event::Key { modifiers, .. } = &mut back {
        *modifiers = Modifiers::SHIFT;
    }
    send(&mut app, vec![back]);
    assert_eq!(focus(&app.state, &ctx).map(|f| f.part), Some(Part::Workspace));
    send(&mut app, vec![key(Escape), Event::Text("editor".into())]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "editor");
    Ok(())
}

#[test]
fn explorer_click_focus_skips_hidden_sections_and_yields_to_dialogs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, _) = project(dir.path())?;
    let send = |app: &mut VsrApp, events| batch_at(app, &ctx, pos2(820., 610.), events);
    send(&mut app, vec![key(Key::E)]);
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<ExplorerView>(explorer_id(&app.state)).hide_outline = true
    });
    let labels = send(&mut app, vec![]);
    let pos = labels.iter().find(|(t, _)| t == "Timeline").unwrap().1;
    send(&mut app, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        send(
            &mut app,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    assert!(view(&app, &ctx).timeline);
    send(&mut app, vec![key(Key::ArrowUp), key(Key::Space)]);
    assert!(view(&app, &ctx).collapsed);
    crate::actions::open_overlay(&mut app.state, Overlay::CommandPalette);
    send(&mut app, vec![key(Key::ArrowRight)]);
    assert!(view(&app, &ctx).collapsed);
    assert!(focus(&app.state, &ctx).is_none());
    Ok(())
}

fn paint(app: &mut VsrApp, ctx: &Context, width: f32, height: f32) -> egui::FullOutput {
    app.state.sidebar_visible = true;
    app.state.active_view = ActivityView::Explorer;
    let input = RawInput {
        screen_rect: Some(Rect::from_min_max(Pos2::ZERO, pos2(width, height))),
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
            crate::ui::sidebar::show(&mut app.state, ui);
        });
    })
}

fn text_pos(output: &egui::FullOutput, name: &str) -> Pos2 {
    output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == name => Some(t.pos),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {name}"))
}

#[test]
fn explorer_tree_alignment_selection_and_guides_follow_theme_and_depth() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    app.state.open_file(&root.join("lib/src/a.txt")).unwrap();
    app.state.editor_focused = true;
    let output = paint(&mut app, &ctx, 260., 500.);
    assert_eq!(text_pos(&output, "project").x, 29.);
    assert_eq!(text_pos(&output, "Outline").x, 29.);
    assert_eq!(text_pos(&output, "Timeline").y - text_pos(&output, "Outline").y, 28.);
    for (name, x) in [("lib", 35.), ("src", 43.), ("a.txt", 51.), ("z.txt", 35.)] {
        assert_eq!(text_pos(&output, name).x, x);
    }
    for (key, value) in [
        ("list.inactiveSelectionBackground", "#234567"),
        ("tree.indentGuidesStroke", "#256789"),
        ("tree.inactiveIndentGuidesStroke", "#345678"),
        ("sideBarSectionHeader.border", "#456789"),
    ] {
        app.state.theme.raw_colors.insert(key.into(), value.into());
    }
    let active = Color32::from_rgb(0x25, 0x67, 0x89);
    let idle = Color32::from_rgb(0x34, 0x56, 0x78);
    let lines = |output: &egui::FullOutput, color| {
        output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::LineSegment { points, stroke } if stroke.color == color => Some(*points),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    app.state.settings.extra.insert("workbench.tree.indent".into(), 16.into());
    let output = paint(&mut app, &ctx, 260., 500.);
    assert_eq!(text_pos(&output, "a.txt").x, 67.);
    assert!(output.shapes.iter().any(|s| matches!(&s.shape, Shape::Rect(r)
        if r.fill == Color32::from_rgb(0x23,0x45,0x67)
            && r.rect == Rect::from_min_max(pos2(5., 105.), pos2(255., 127.))
            && r.corner_radius.nw == 4)));
    assert_eq!(
        lines(&output, active),
        [[pos2(37.5, 105.), pos2(37.5, 127.)], [pos2(37.5, 127.), pos2(37.5, 149.)],]
    );
    assert!(lines(&output, idle).is_empty());
    assert_eq!(
        lines(&output, Color32::from_rgb(0x45, 0x67, 0x89)),
        [[pos2(9., 444.5), pos2(251., 444.5)], [pos2(9., 472.5), pos2(251., 472.5)],]
    );
    let guides = "workbench.tree.renderIndentGuides";
    app.state.settings.extra.insert(guides.into(), "always".into());
    assert_eq!(lines(&paint(&mut app, &ctx, 260., 500.), idle).len(), 3);
    app.state.settings.extra.insert(guides.into(), "none".into());
    assert!(lines(&paint(&mut app, &ctx, 260., 500.), active).is_empty());
    Ok(())
}

#[test]
fn explorer_narrow_unicode_labels_fit_without_changing_the_open_path() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    let name = "длинное_имя_文件_👩‍💻_\u{202e}_окончание.txt";
    let path = root.join("lib/src").join(name);
    fs::write(&path, "text")?;
    app.state.open_file(&path).unwrap();
    app.state.settings.extra.insert("workbench.tree.indent".into(), 40.into());
    let output = paint(&mut app, &ctx, 112., 460.);
    let shown = crate::ui::review::text(name);
    assert!(output.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
        if t.galley.text() == shown && t.galley.elided && t.galley.rows.len() == 1
            && t.pos.x + t.galley.size().x <= 104.)));
    let compact = paint(&mut app, &ctx, 112., 98.);
    assert!(text_pos(&compact, "Outline").y < text_pos(&compact, "Timeline").y);
    assert_eq!(app.state.active_doc().unwrap().path.as_deref(), Some(path.as_path()));
    Ok(())
}
