use super::*;
use crate::actions::execute_command;
use crate::app::VsrApp;
use crate::state::{Overlay, PanelTab};
use eframe::App;
use egui::{pos2, Modifiers, PointerButton, Pos2, RawInput, Rect};
use std::fs;

mod headers;
mod rename;

const FOCUS: &str = "workbench.files.action.focusFilesExplorer";

fn project(base: &Path) -> anyhow::Result<(VsrApp, Context, PathBuf)> {
    let paths = vsr_core::AppPaths::from_root_dirs(
        base.join("config"),
        base.join("data"),
        base.join("cache"),
    );
    let state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let ctx = Context::default();
    let mut app = VsrApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), state);
    let root = base.canonicalize()?.join("project");
    fs::create_dir_all(root.join("lib/src"))?;
    for name in ["lib/src/a.txt", "lib/src/b.txt", "z.txt"] {
        fs::write(root.join(name), name)?;
    }
    app.state.workspace_root = Some(root.clone());
    app.state.file_tree = Some(FileTree::new(&root, &[])?);
    app.state.sidebar_visible = false;
    app.state.panel_visible = false;
    app.state.sidebar_width = 170.;
    app.state.new_untitled_tab();
    Ok((app, ctx, root))
}

fn key(key: Key) -> Event {
    let mut modifiers = Modifiers::NONE;
    if key == Key::E {
        modifiers.ctrl = true;
        modifiers.command = true;
        modifiers.shift = true;
    }
    Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers }
}

fn menu(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::ALT,
    }
}

// Use the full workbench order, including title menus, the narrow side bar,
// the editor and overlays. Drain the repaints requested by OrderedInput.
fn batch(app: &mut VsrApp, ctx: &Context, events: Vec<Event>) -> Vec<(String, Pos2)> {
    batch_at(app, ctx, pos2(400., 280.), events)
}

fn batch_at(
    app: &mut VsrApp,
    ctx: &Context,
    size: Pos2,
    mut events: Vec<Event>,
) -> Vec<(String, Pos2)> {
    let mut frame = eframe::Frame::_new_kittest();
    let mut labels = Vec::new();
    for pass in 0..24 {
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_max(Pos2::ZERO, size)),
            events: std::mem::take(&mut events),
            ..Default::default()
        };
        app.raw_input_hook(ctx, &mut raw);
        if pass != 0 && raw.events.is_empty() {
            return labels;
        }
        let output = ctx.run(raw, |ctx| app.update(ctx, &mut frame));
        labels = output
            .shapes
            .iter()
            .filter_map(|s| {
                let egui::Shape::Text(t) = &s.shape else { return None };
                Some((t.galley.text().to_owned(), t.pos + t.galley.size() * 0.5))
            })
            .collect();
    }
    panic!("Explorer input queue did not drain");
}

fn selected(app: &VsrApp, ctx: &Context) -> Option<PathBuf> {
    let view = ctx.data(|d| d.get_temp::<ExplorerView>(explorer_id(&app.state)))?;
    view.selection().map(PathBuf::from)
}

#[test]
fn local_outline_tracks_drafts_depth_and_scalar_columns_without_a_server() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    let path = root.join("orbit.rs");
    let disk = "mod planet {\r\n    /* 🚀 */ fn radius() {}\r\n}\r\nfn after() {}\r\n";
    fs::write(&path, disk)?;
    app.state.open_file(&path).unwrap();
    app.state.sidebar_visible = true;
    app.state.active_view = ActivityView::Explorer;
    let view = ExplorerView { outline: true, ..Default::default() };
    ctx.data_mut(|d| d.insert_temp(explorer_id(&app.state), view));
    let frame = |app: &mut VsrApp, events| batch_at(app, &ctx, pos2(880., 760.), events);
    // The side bar paints before the first syntax tree is available.
    frame(&mut app, vec![]);
    let labels = frame(&mut app, vec![]);
    let at = |labels: &[(String, Pos2)], text: &str| {
        labels
            .iter()
            .find(|(t, _)| t == text)
            .unwrap_or_else(|| panic!("missing {text}: {labels:?}"))
            .1
    };
    let old = at(&labels, "radius");
    assert!(old.x > at(&labels, "planet").x);
    assert!(old.x > at(&labels, "after").x);
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(&mut app, vec![Event::PointerMoved(old), press(old, true)]);
    let draft = disk.replace("radius", "высота");
    let origin = vsr_core::Position::new(0, 3);
    let doc = app.state.active_doc_mut().unwrap();
    doc.replace_all_text(&draft);
    doc.set_cursor_position(origin);
    frame(&mut app, vec![]);
    let labels = frame(&mut app, vec![press(old, false)]);
    assert_eq!(app.state.active_doc().unwrap().cursor_position(), origin);
    assert!(!labels.iter().any(|(t, _)| t == "radius"));
    let pos = at(&labels, "высота");
    frame(&mut app, vec![Event::PointerMoved(pos), press(pos, true)]);
    frame(&mut app, vec![press(pos, false)]);
    let doc = app.state.active_doc().unwrap();
    let column = "    /* 🚀 */ fn ".chars().count();
    assert_eq!(doc.cursor_position(), vsr_core::Position::new(1, column));
    assert!(app.state.lsp_host.document_client(&path, doc.language).is_none());
    assert_eq!(doc.buffer.text(), draft);
    assert_eq!(fs::read_to_string(&path)?, disk);
    execute_command(&mut app.state, &ctx, "workbench.action.navigateBack");
    assert_eq!(app.state.active_doc().unwrap().cursor_position(), origin);
    Ok(())
}

#[test]
fn explorer_visible_rows_in_order_and_escape_returns_typing_to_editor() -> anyhow::Result<()> {
    use Key::*;
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    let draft = app.state.active_tab;
    assert!(vsr_core::find_command(FOCUS).is_some());
    batch(&mut app, &ctx, vec![key(E), key(E), key(ArrowRight), key(ArrowRight)]);
    assert!(app.state.sidebar_visible && explorer_focused(&app.state, &ctx));
    assert_eq!(selected(&app, &ctx), Some(root.join("lib/src")));
    batch(&mut app, &ctx, vec![key(Enter), key(ArrowRight), key(ArrowDown)]);
    assert_eq!(selected(&app, &ctx), Some(root.join("lib/src/b.txt")));
    batch(&mut app, &ctx, vec![key(ArrowLeft), key(ArrowLeft), key(ArrowDown)]);
    assert_eq!(selected(&app, &ctx), Some(root.join("z.txt")));
    batch(&mut app, &ctx, vec![key(ArrowUp), key(ArrowRight), key(ArrowRight)]);
    assert_eq!(selected(&app, &ctx), Some(root.join("lib/src/a.txt")));
    assert_eq!(app.state.active_tab, draft);
    assert!(app.state.active_doc().unwrap().buffer.is_empty());
    batch(&mut app, &ctx, vec![key(Escape), Event::Text("draft".into())]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "draft");
    execute_command(&mut app.state, &ctx, FOCUS);
    batch(&mut app, &ctx, vec![key(Enter)]);
    assert!(app.state.editor_focused);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "lib/src/a.txt");
    Ok(())
}

#[test]
fn explorer_mouse_focus_scroll_and_refresh_keep_enter_on_the_same_path() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    for i in 0..40 {
        fs::write(root.join(format!("item{i:02}.txt")), "")?;
    }
    app.state.file_tree.as_mut().unwrap().refresh_dir(&root)?;
    app.state.sidebar_visible = true;
    app.state.active_view = ActivityView::Explorer;
    let rows = batch(&mut app, &ctx, vec![]);
    let pos = rows.iter().find(|(t, _)| t == "lib").unwrap().1;
    batch(&mut app, &ctx, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        batch(
            &mut app,
            &ctx,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    assert!(explorer_focused(&app.state, &ctx));
    assert!(app.state.file_tree.as_ref().unwrap().find_node(&root.join("lib")).unwrap().expanded);
    let end = batch(&mut app, &ctx, vec![key(Key::End)]);
    assert!(end.iter().any(|(t, _)| t == "z.txt"), "{end:?}");
    let home = batch(&mut app, &ctx, vec![key(Key::Home)]);
    assert!(home.iter().any(|(t, _)| t == "lib"), "{home:?}");
    batch(&mut app, &ctx, vec![key(Key::End), key(Key::ArrowUp)]);
    fs::write(root.join("first.txt"), "")?;
    app.state.file_tree.as_mut().unwrap().refresh_dir(&root)?;
    batch(&mut app, &ctx, vec![key(Key::ArrowDown)]);
    assert_eq!(selected(&app, &ctx), Some(root.join("z.txt")));
    app.state.file_tree = Some(FileTree::new(&root, &["z.txt".into()])?);
    assert!(app.state.file_tree.as_ref().unwrap().find_node(&root.join("z.txt")).is_none());
    let draft = app.state.active_tab;
    batch(&mut app, &ctx, vec![key(Key::Enter)]);
    assert_eq!(app.state.active_tab, draft);
    assert_eq!(selected(&app, &ctx), None);
    Ok(())
}

#[test]
fn explorer_find_in_folder_uses_selected_file_even_after_root_reorder() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, left) = project(dir.path())?;
    let right = left.with_file_name("other");
    fs::create_dir_all(right.join("lib"))?;
    fs::write(right.join("lib/z.txt"), "")?;
    app.state.folders = vec![(left.clone(), "Same".into()), (right.clone(), "Same".into())];
    let mut tree = FileTree::from_folders(&app.state.folders, &[])?;
    tree.expand(&right.join("lib"))?;
    app.state.file_tree = Some(tree);
    app.state.open_file(&left.join("z.txt")).unwrap();
    batch(&mut app, &ctx, vec![key(Key::E)]);
    assert_eq!(selected(&app, &ctx), Some(left.join("z.txt")));
    batch(&mut app, &ctx, vec![key(Key::End)]);
    assert_eq!(selected(&app, &ctx), Some(right.join("lib/z.txt")));
    let state = &mut app.state;
    assert!(state.file_tree.as_mut().unwrap().move_workspace_folder(&state.folders, 1, 0));
    state.folders.swap(0, 1);
    execute_command(state, &ctx, "filesExplorer.findInFolder");
    assert_eq!(state.search.folder_scope, Some(right.join("lib")));
    assert_eq!(state.active_view, ActivityView::Search);
    Ok(())
}

#[test]
fn explorer_focus_respects_shortcuts_terminal_fields_and_dialogs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    app.state.panel_visible = true;
    app.state.active_panel_tab = PanelTab::Terminal;
    app.state.terminal_focused = true;
    batch(&mut app, &ctx, vec![key(Key::E)]);
    assert!(!app.state.sidebar_visible);
    app.state.panel_visible = false;
    app.state.terminal_focused = false;
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"ctrl+shift+e","command":"-workbench.view.explorer"},
        {"key":"down","command":"workbench.action.togglePanel","when":"filesExplorerFocus"}
    ]"#,
    )?;
    batch(&mut app, &ctx, vec![key(Key::E)]);
    assert!(!app.state.sidebar_visible);
    execute_command(&mut app.state, &ctx, FOCUS);
    batch(&mut app, &ctx, vec![key(Key::ArrowDown)]);
    assert!(app.state.panel_visible);
    assert_eq!(selected(&app, &ctx), Some(root.join("lib")));
    app.state.panel_visible = false;
    app.state.overlay = Overlay::CommandPalette;
    batch(&mut app, &ctx, vec![key(Key::End)]);
    assert_eq!(selected(&app, &ctx), Some(root.join("lib")));
    app.state.overlay = Overlay::None;
    execute_command(&mut app.state, &ctx, FOCUS);
    batch(&mut app, &ctx, vec![]);
    execute_command(&mut app.state, &ctx, "actions.find");
    batch(&mut app, &ctx, vec![key(Key::End)]);
    assert_eq!(selected(&app, &ctx), Some(root.join("lib")));
    assert!(!explorer_focused(&app.state, &ctx));
    Ok(())
}

#[test]
fn explorer_does_not_navigate_under_the_title_menu_or_across_workspaces() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    batch(&mut app, &ctx, vec![key(Key::E)]);
    batch(&mut app, &ctx, vec![menu(Key::R), key(Key::End)]);
    assert!(!explorer_focused(&app.state, &ctx));
    assert_eq!(selected(&app, &ctx), Some(root.join("lib")));
    batch(&mut app, &ctx, vec![key(Key::Escape)]);
    assert!(explorer_focused(&app.state, &ctx));
    batch(&mut app, &ctx, vec![key(Key::E), key(Key::End)]);
    assert_eq!(selected(&app, &ctx), Some(root.join("z.txt")));
    let other = root.with_file_name("other");
    fs::create_dir(&other)?;
    fs::write(other.join("z.txt"), "other")?;
    app.state.file_tree = Some(FileTree::new(&other, &[])?);
    app.state.workspace_root = Some(other);
    let draft = app.state.active_tab;
    batch(&mut app, &ctx, vec![key(Key::Enter)]);
    assert_eq!(app.state.active_tab, draft);
    assert!(!explorer_focused(&app.state, &ctx));
    assert_eq!(selected(&app, &ctx), None);
    Ok(())
}

#[test]
fn explorer_resumes_after_menu_escape_without_a_second_focus_command() -> anyhow::Result<()> {
    for batched in [false, true] {
        let dir = tempfile::tempdir()?;
        let (mut app, ctx, root) = project(dir.path())?;
        let send = |app: &mut VsrApp, events| batch_at(app, &ctx, pos2(440., 302.), events);
        send(&mut app, vec![key(Key::E), key(Key::End)]);
        assert_eq!(selected(&app, &ctx), Some(root.join("z.txt")));
        if batched {
            send(&mut app, vec![menu(Key::F), key(Key::ArrowUp), key(Key::Escape)]);
        } else {
            send(&mut app, vec![menu(Key::R)]);
            send(&mut app, vec![key(Key::ArrowUp)]);
            send(&mut app, vec![]);
            assert!(!explorer_focused(&app.state, &ctx));
            send(&mut app, vec![key(Key::Escape)]);
        }
        assert!(explorer_focused(&app.state, &ctx));
        assert_eq!(selected(&app, &ctx), Some(root.join("z.txt")));
        send(&mut app, vec![key(Key::Enter), Event::Text("open ".into())]);
        let doc = app.state.active_doc().unwrap();
        assert_eq!(doc.path, Some(root.join("z.txt")));
        assert_eq!(doc.buffer.text(), "open z.txt");
    }
    Ok(())
}

#[test]
fn explorer_menu_dismissal_respects_search_commands_editor_clicks_and_modals() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, _) = project(dir.path())?;
    let send = |app: &mut VsrApp, events| batch_at(app, &ctx, pos2(940., 630.), events);
    let click = |app: &mut VsrApp, pos| {
        send(app, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            send(
                app,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
    };
    send(&mut app, vec![key(Key::E), menu(Key::E)]);
    let labels = send(&mut app, vec![]);
    let pos = labels.iter().find(|(t, _)| t == "Find in Files").unwrap().1;
    click(&mut app, pos);
    send(&mut app, vec![Event::Text("query".into())]);
    assert_eq!(app.state.active_view, ActivityView::Search);
    assert_eq!(app.state.search.query, "query");
    assert!(!explorer_focused(&app.state, &ctx));

    send(&mut app, vec![key(Key::E), menu(Key::R)]);
    click(&mut app, pos2(700., 445.));
    send(&mut app, vec![Event::Text("editor".into())]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "editor");
    assert!(!explorer_focused(&app.state, &ctx));

    send(&mut app, vec![key(Key::E), menu(Key::R)]);
    crate::actions::open_overlay(&mut app.state, Overlay::CommandPalette);
    send(&mut app, vec![key(Key::Escape)]);
    assert_eq!(app.state.overlay, Overlay::None);
    assert!(!explorer_focused(&app.state, &ctx));
    Ok(())
}
