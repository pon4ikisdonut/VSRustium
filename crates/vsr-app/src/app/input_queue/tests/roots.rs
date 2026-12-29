use super::{key_event, run_batch, VsrApp};
use crate::state::Overlay;
use egui::{Context, Event, Key};
use std::fs;
use vsr_core::Position;

const COMMAND: &str = "workbench.action.quickOpenInWorkspaceFolder";

fn empty_app(root: &std::path::Path) -> anyhow::Result<(VsrApp, Context)> {
    let (mut app, ctx) = super::editing_app(root)?;
    if let Some(welcome) = app.state.active_tab {
        app.state.close_tab(welcome);
    }
    assert!(app.state.tabs.is_empty());
    Ok((app, ctx))
}

fn palette(app: &mut VsrApp, ctx: &Context) {
    run_batch(
        app,
        ctx,
        vec![
            key_event(Key::F1, true),
            key_event(Key::F1, false),
            Event::Text("Quick Open in Workspace Folder".into()),
            key_event(Key::Enter, true),
            key_event(Key::Enter, false),
        ],
    );
    assert!(matches!(app.state.overlay, Overlay::QuickOpenRoots(_)));
}

fn choose(app: &mut VsrApp, ctx: &Context, text: &str) {
    run_batch(
        app,
        ctx,
        vec![Event::Text(text.into()), key_event(Key::Enter, true), key_event(Key::Enter, false)],
    );
}

#[test]
fn quick_open_roots_palette_scopes_duplicate_names_without_an_editor() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = empty_app(tmp.path())?;
    let base = tmp.path().canonicalize()?;
    let left = base.join("client/src");
    let right = base.join("сервер/src");
    let first = left.join("@main.txt");
    let second = right.join("@main.txt");
    for path in [&first, &second] {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, "line one\r\n🌎abc\r\n")?;
    }
    let workspace = base.join("roots.code-workspace");
    fs::write(
        &workspace,
        r#"{"folders":[{"path":"client/src","name":"API"},{"path":"сервер/src","name":"API"}]}"#,
    )?;
    assert!(app.state.open_workspace(&workspace));
    app.state.file_index = vec![first.clone(), second.clone()].into();
    app.state.git.current.root = Some(left.clone());
    app.state.git.current.commit_message = "draft commit".into();
    let session = app.state.git.session();
    assert!(app.state.active_doc().is_none());
    assert_eq!(vsr_core::find_command(COMMAND).unwrap().keybinding_hint, None);
    palette(&mut app, &ctx);
    run_batch(
        &mut app,
        &ctx,
        vec![key_event(Key::ArrowDown, true), key_event(Key::ArrowDown, false)],
    );
    assert_eq!(app.state.overlay_selected_idx, 1);
    run_batch(&mut app, &ctx, vec![key_event(Key::Enter, true), key_event(Key::Enter, false)]);
    assert!(matches!(&app.state.overlay, Overlay::QuickOpenFolder(scope) if scope.dir == right));
    assert!(app.state.overlay_query.is_empty() && app.state.active_doc().is_none());
    choose(&mut app, &ctx, "@main.txt:2:3");
    assert_eq!(app.state.overlay, Overlay::None);
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.path.as_ref(), Some(&second));
    assert_eq!(doc.cursor_position(), Position::new(1, 2));
    doc.insert_text("draft");
    let draft = app.state.active_tab.unwrap();
    let version = app.state.active_doc().unwrap().version;
    palette(&mut app, &ctx);
    choose(&mut app, &ctx, "client/src");
    assert!(matches!(&app.state.overlay, Overlay::QuickOpenFolder(scope) if scope.dir == left));
    choose(&mut app, &ctx, "@main.txt");
    assert_eq!(app.state.active_doc().unwrap().path.as_ref(), Some(&first));
    palette(&mut app, &ctx);
    choose(&mut app, &ctx, "СЕРВЕР");
    choose(&mut app, &ctx, "@main.txt:1");
    assert_eq!(app.state.active_tab, Some(draft));
    let doc = app.state.active_doc().unwrap();
    assert_eq!(doc.version, version);
    assert!(doc.is_dirty() && doc.history.can_undo());
    assert_eq!(doc.cursor_position(), Position::new(0, 0));
    assert_eq!(fs::read_to_string(&second)?, "line one\r\n🌎abc\r\n");
    assert_eq!(app.state.workspace_file.as_ref(), Some(&workspace));
    assert_eq!(app.state.workspace_root.as_ref(), Some(&left));
    assert!(app.state.git.valid(&session));
    assert_eq!(app.state.git.current.root.as_ref(), Some(&left));
    assert_eq!(app.state.git.current.commit_message, "draft commit");
    assert!(app.state.terminal_manager.is_empty());
    Ok(())
}

#[test]
fn quick_open_roots_esc_and_workspace_changes_do_not_retarget_enter() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = empty_app(tmp.path())?;
    let base = tmp.path().canonicalize()?;
    let first = base.join("one");
    let second = base.join("two");
    for root in [&first, &second] {
        fs::create_dir(root)?;
        fs::write(root.join("target.txt"), "file")?;
    }
    assert!(app.state.activate_folders(
        vec![(first.clone(), "@one".into()), (second.clone(), ">two".into())],
        None
    ));
    let tab = app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().insert_text("keep");
    let escape = |app: &mut VsrApp| {
        run_batch(app, &ctx, vec![key_event(Key::Escape, true), key_event(Key::Escape, false)])
    };
    palette(&mut app, &ctx);
    run_batch(&mut app, &ctx, vec![Event::Text("@one".into())]);
    assert!(matches!(app.state.overlay, Overlay::QuickOpenRoots(_)));
    assert!(app.state.document_symbol_picker.is_none());
    escape(&mut app);
    assert_eq!(app.state.overlay, Overlay::None);
    palette(&mut app, &ctx);
    choose(&mut app, &ctx, ">two");
    assert!(matches!(&app.state.overlay, Overlay::QuickOpenFolder(scope) if scope.dir == second));
    escape(&mut app);
    assert_eq!(app.state.overlay, Overlay::None);
    palette(&mut app, &ctx);
    app.state.move_workspace_folder(&first, crate::multi::FolderMove::Down)?;
    run_batch(&mut app, &ctx, vec![Event::Text("tw".into())]);
    assert!(matches!(app.state.overlay, Overlay::QuickOpenRoots(_)));
    assert_eq!(app.state.overlay_query, "tw");
    choose(&mut app, &ctx, "o");
    assert_eq!(app.state.overlay, Overlay::None);
    assert!(app.state.status_toast.as_ref().unwrap().message.contains("folders changed"));
    palette(&mut app, &ctx);
    choose(&mut app, &ctx, "@one");
    assert!(matches!(&app.state.overlay, Overlay::QuickOpenFolder(scope) if scope.dir == first));
    app.state.remove_folder(&first);
    app.state.file_index = vec![first.join("target.txt"), second.join("target.txt")].into();
    choose(&mut app, &ctx, "target.txt");
    assert_eq!(app.state.overlay, Overlay::None);
    assert_eq!(app.state.tabs.len(), 1);
    assert_eq!(app.state.active_tab, Some(tab));
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "keep");
    assert!(app.state.active_doc_mut().unwrap().undo());
    assert!(app.state.active_doc().unwrap().buffer.is_empty());
    Ok(())
}

#[test]
fn quick_open_roots_empty_and_single_root_preserve_focus_until_selection() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = empty_app(tmp.path())?;
    palette(&mut app, &ctx);
    choose(&mut app, &ctx, "missing");
    assert!(matches!(app.state.overlay, Overlay::QuickOpenRoots(_)));
    run_batch(&mut app, &ctx, vec![key_event(Key::Escape, true), key_event(Key::Escape, false)]);
    assert!(app.state.tabs.is_empty());

    let root = tmp.path().canonicalize()?.join("single");
    fs::create_dir(&root)?;
    let first = root.join("first.txt");
    let next = root.join("next.txt");
    fs::write(&first, "initial")?;
    fs::write(&next, "other")?;
    app.state.open_folder(&root);
    app.state.file_index = vec![first.clone(), next.clone()].into();
    let tab = app.state.open_file(&first).unwrap();
    app.state.active_doc_mut().unwrap().insert_text("draft ");
    app.state.settings.files_auto_save = vsr_config::AutoSave::OnFocusChange;
    let update = |app: &mut VsrApp, editor| {
        app.autosave.update(&mut app.state, true, editor, std::time::Instant::now());
    };
    update(&mut app, true);
    for accept in [false, true] {
        palette(&mut app, &ctx);
        update(&mut app, false);
        choose(&mut app, &ctx, "single");
        assert!(matches!(&app.state.overlay, Overlay::QuickOpenFolder(scope) if scope.dir == root));
        update(&mut app, false);
        assert_eq!(fs::read_to_string(&first)?, "initial");
        if accept {
            choose(&mut app, &ctx, "next.txt");
            update(&mut app, true);
            assert_eq!(app.state.active_doc().unwrap().path.as_ref(), Some(&next));
            assert_eq!(fs::read_to_string(&first)?.trim_end(), "draft initial");
        } else {
            run_batch(
                &mut app,
                &ctx,
                vec![key_event(Key::Escape, true), key_event(Key::Escape, false)],
            );
            update(&mut app, true);
            assert_eq!(app.state.active_tab, Some(tab));
            assert!(app.state.active_doc().unwrap().is_dirty());
        }
    }
    Ok(())
}

#[test]
fn quick_open_roots_narrow_picker_shows_distinct_paths_and_opens_clicked_row() -> anyhow::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = empty_app(tmp.path())?;
    let left = tmp.path().join("client/src");
    let right = tmp.path().join("server/src");
    app.state.folders = vec![(left.clone(), "API".into()), (right.clone(), "API".into())];
    app.state.workspace_root = Some(left.clone());
    crate::actions::execute_command(&mut app.state, &ctx, COMMAND);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260., 240.));
    let mut frame = |events| {
        ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
            crate::ui::overlays::show(&mut app.state, ctx)
        })
    };
    frame(vec![]);
    let output = frame(vec![]);
    let visible = |label: &str| {
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let clip = s.clip_rect.intersect(screen);
                    let bounds = t.visual_bounding_rect().intersect(clip);
                    assert!(bounds.is_positive(), "{label} clipped by {clip:?}");
                    Some(bounds.center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"))
    };
    let first = visible("1. API");
    let second = visible("2. API");
    assert!(first.y < visible(&left.to_string_lossy()).y);
    let pos = visible(&right.to_string_lossy());
    assert!(second.y < pos.y);
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![Event::PointerMoved(pos)]);
    frame(vec![button(true)]);
    frame(vec![button(false)]);
    assert!(matches!(&app.state.overlay, Overlay::QuickOpenFolder(scope) if scope.dir == right));
    app.state.folders[1].1 = "Renamed".into();
    assert!(!app.state.overlay.root_picker().unwrap().valid(&app.state));
    Ok(())
}
