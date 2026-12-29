use crate::actions::execute_command;
use crate::state::{ActivityView, AsyncMessage, VsrAppState};
use crate::ui::sidebar;
use egui::{pos2, vec2, Context, Event, PointerButton, Pos2, RawInput, Rect};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use vsr_core::AppPaths;

fn project(base: &Path) -> (VsrAppState, Context, PathBuf, PathBuf) {
    let paths =
        AppPaths::from_root_dirs(base.join("config"), base.join("data"), base.join("cache"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    let left = base.join("left");
    let right = base.join("right");
    for root in [&left, &right] {
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.txt"), "needle").unwrap();
        fs::write(root.join("other.txt"), "needle").unwrap();
        state.folders.push((root.clone(), "Same".into()));
    }
    state.workspace_root = Some(left.clone());
    let mut tree = vsr_workspace::FileTree::from_folders(&state.folders, &[]).unwrap();
    tree.collapse(&left);
    tree.collapse(&right);
    state.file_tree = Some(tree);
    state.sidebar_visible = true;
    state.active_view = ActivityView::Explorer;
    state.search.query = "needle".into();
    state.search.replace_text = "done".into();
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    (state, ctx, left, right)
}

fn wait(state: &mut VsrAppState) {
    let end = Instant::now() + Duration::from_secs(8);
    while state.search.running || state.search.replace_running {
        state.drain_async_messages();
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(state.search.error.is_none(), "{:?}", state.search.error);
    assert!(state.search.replace_error.is_none(), "{:?}", state.search.replace_error);
}

#[test]
fn find_in_folder_command_invalidates_stale_preview_and_replaces_only_the_active_subtree() {
    let temp = tempfile::tempdir().unwrap();
    let (mut state, ctx, left, right) = project(&temp.path().canonicalize().unwrap());
    let path = right.join("src/main.txt");
    state.open_file(&path).unwrap();
    state.search.include_glob = "src/*.txt".into();
    state.trigger_workspace_search();
    state.trigger_replace_preview();
    let old = state.search.last_generation;
    let preview = state.search.replace_generation;
    execute_command(&mut state, &ctx, "filesExplorer.findInFolder");
    assert_eq!(state.active_view, ActivityView::Search);
    assert!(state.search.request_focus && !state.editor_focused);
    assert_eq!(state.search.folder_scope, Some(right.join("src")));
    assert_eq!(state.search.include_glob, "src/*.txt");
    assert!(state.search.last_generation > old && state.search.replace_generation > preview);
    state
        .async_tx
        .send(AsyncMessage::SearchFinished { generation: old, result: Err("late".into()) })
        .unwrap();
    state
        .async_tx
        .send(AsyncMessage::ReplacePreviewFinished {
            generation: preview,
            result: Err("late".into()),
        })
        .unwrap();
    wait(&mut state);
    assert!(state.search.replace_preview.is_empty());
    assert_eq!(state.search.summary.results.len(), 1);
    assert_eq!(state.search.summary.results[0].path, path);
    execute_command(&mut state, &ctx, "workbench.action.replaceInFiles");
    state.trigger_replace_preview();
    wait(&mut state);
    assert_eq!(state.search.replace_preview.len(), 1);
    assert_eq!(state.search.replace_preview[0].path, path);
    state.trigger_replace_all();
    wait(&mut state);
    assert_eq!(fs::read_to_string(path).unwrap(), "done");
    assert_eq!(fs::read_to_string(left.join("src/main.txt")).unwrap(), "needle");
    assert_eq!(fs::read_to_string(right.join("other.txt")).unwrap(), "needle");
    state.remove_folder(&right);
    assert!(state.search.folder_scope.is_none());
    assert!(state.search.replace_preview.is_empty());
}

fn frame(state: &mut VsrAppState, ctx: &Context, events: Vec<Event>) -> Vec<(String, Pos2)> {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(740., 550.))),
        events,
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| {
        let panel = egui::SidePanel::left("sidebar")
            .exact_width(176.)
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| sidebar::show(state, ui));
        assert_eq!(panel.response.rect.width(), 176.);
    });
    output
        .shapes
        .iter()
        .filter_map(|s| {
            let egui::Shape::Text(t) = &s.shape else { return None };
            Some((t.galley.text().to_owned(), t.pos + t.galley.size() * 0.5))
        })
        .collect()
}

fn click(state: &mut VsrAppState, ctx: &Context, pos: Pos2, button: PointerButton) {
    frame(state, ctx, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        frame(
            state,
            ctx,
            vec![Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE }],
        );
    }
}

#[test]
fn find_in_folder_drops_a_root_selection_when_the_explorer_row_disappears() {
    for selected_left in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let (mut state, ctx, left, right) = project(&temp.path().canonicalize().unwrap());
        let active = left.join("src/main.txt");
        state.open_file(&active).unwrap();
        frame(&mut state, &ctx, vec![]);
        let rows = frame(&mut state, &ctx, vec![]);
        let roots: Vec<_> = rows.iter().filter(|(label, _)| label == "Same").collect();
        assert_eq!(roots.len(), 2, "{rows:?}");
        let pos = roots[usize::from(!selected_left)].1;
        click(&mut state, &ctx, pos, PointerButton::Primary);
        assert!(!state.editor_focused, "selected_left={selected_left}, pos={pos:?}, rows={rows:?}");
        let id = sidebar::explorer_id(&state);
        let selected = ctx.data(|d| d.get_temp::<sidebar::ExplorerView>(id)).unwrap().selected_dir;
        assert_eq!(selected.as_ref(), Some(if selected_left { &left } else { &right }));
        // The window retains its identity but the remaining root is now invisible.
        state.remove_folder(&right);
        frame(&mut state, &ctx, vec![]);
        assert_eq!(sidebar::explorer_id(&state), id);
        execute_command(&mut state, &ctx, "filesExplorer.findInFolder");
        assert_eq!(state.search.folder_scope, Some(left.join("src")));
        state.trigger_replace_preview();
        wait(&mut state);
        assert_eq!(state.search.replace_preview.len(), 1);
        assert_eq!(state.search.replace_preview[0].path, active);
    }
}

#[test]
fn find_in_folder_explorer_menu_and_narrow_search_clear_the_exact_scope() {
    let temp = tempfile::tempdir().unwrap();
    let (mut state, ctx, _, right) = project(&temp.path().canonicalize().unwrap());
    frame(&mut state, &ctx, vec![]);
    // Both roots are collapsed and have the same visible label.
    let row = pos2(42., 90.);
    click(&mut state, &ctx, row, PointerButton::Secondary);
    frame(&mut state, &ctx, vec![]);
    let menu = frame(&mut state, &ctx, vec![]);
    let (_, pos) =
        menu.iter().find(|(t, _)| t == "Find in Folder…").unwrap_or_else(|| panic!("{menu:?}"));
    click(&mut state, &ctx, *pos, PointerButton::Primary);
    assert_eq!(state.search.folder_scope.as_ref(), Some(&right));
    wait(&mut state);
    assert_eq!(state.search.summary.results.len(), 2);
    assert!(state.search.summary.results.iter().all(|hit| hit.path.starts_with(&right)));
    frame(&mut state, &ctx, vec![]);
    let scope = frame(&mut state, &ctx, vec![]);
    assert!(scope.iter().any(|(t, _)| t.contains("2 · Same")), "{scope:?}");
    let (_, pos) = scope.iter().find(|(t, _)| t == "×").unwrap_or_else(|| panic!("{scope:?}"));
    click(&mut state, &ctx, *pos, PointerButton::Primary);
    wait(&mut state);
    assert!(state.search.folder_scope.is_none());
    assert_eq!(state.search.summary.results.len(), 4);
    state.active_view = ActivityView::Explorer;
    frame(&mut state, &ctx, vec![]);
    click(&mut state, &ctx, row, PointerButton::Primary);
    execute_command(&mut state, &ctx, "filesExplorer.findInFolder");
    assert_eq!(state.search.folder_scope, Some(right));
}
