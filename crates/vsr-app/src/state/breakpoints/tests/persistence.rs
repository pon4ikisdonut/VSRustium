use super::*;

fn project(base: &Path) -> VsrAppState {
    let root = base.join("project");
    fs::create_dir_all(&root).unwrap();
    let mut state = app(base);
    state.workspace_root = Some(root);
    state.switch_breakpoint_workspace(false);
    state
}

fn store(state: &VsrAppState) -> PathBuf {
    storage::Scope::capture(state).unwrap().unwrap().file()
}

fn source(base: &Path, name: &str) -> PathBuf {
    let path = base.join("project").join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "one\ntwo\nthree\nfour\n").unwrap();
    path
}

fn set_point(state: &mut VsrAppState, path: &Path, line: usize, point: Breakpoint) -> u64 {
    let id = state.open_file(path).unwrap();
    state.active_doc_mut().unwrap().breakpoints.set(line, point);
    state.sync_breakpoints_for_file(path);
    id
}

fn review(state: &mut VsrAppState, line: usize) {
    let index = state.tabs.iter().position(|tab| Some(tab.id) == state.active_tab).unwrap();
    state.edit_breakpoint(index, line);
    let draft = state.debug.breakpoints.draft.take().unwrap();
    assert!(draft.needs_review());
    draft.apply(state).unwrap();
}

#[test]
fn deactivate_breakpoints_preserves_open_closed_and_unreviewed_markers_in_this_window() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let mut state = project(&base);
    let a = source(&base, "a.txt");
    let b = source(&base, "b.txt");
    let id = set_point(&mut state, &a, 1, Breakpoint::Condition("x > 0".into()));
    state.close_tab(id);
    set_point(&mut state, &b, 0, Breakpoint::Line);
    let doc = state.active_doc_mut().unwrap();
    doc.breakpoints.set(1, Breakpoint::PendingCondition("side_effect()".into()));
    doc.breakpoints.set(2, Breakpoint::PendingLog("{f()}".into()));
    let enabled = state.debug_breakpoints();
    assert_eq!(enabled[&a], [DapBreakpointSpec::new(2).with_condition("x > 0")]);
    assert_eq!(enabled[&b], [DapBreakpointSpec::new(1)]);
    let saved = fs::read(store(&state)).unwrap();
    let ctx = egui::Context::default();
    let command = "workbench.debug.viewlet.action.toggleBreakpointsActivatedAction";
    crate::actions::execute_command(&mut state, &ctx, command);
    assert!(state.debug.breakpoints.deactivated);
    state.debug.reset_session();
    assert!(state.debug_breakpoints().is_empty());
    assert_eq!(fs::read(store(&state)).unwrap(), saved);
    assert!(!project(&base).debug.breakpoints.deactivated);
    state.active_doc_mut().unwrap().breakpoints.set(3, Mode::HitCount.validate("2").unwrap());
    assert!(state.debug_breakpoints().is_empty());
    crate::actions::execute_command(&mut state, &ctx, command);
    let restored = state.debug_breakpoints();
    assert_eq!(restored[&a], enabled[&a]);
    assert_eq!(
        restored[&b],
        [DapBreakpointSpec::new(1), DapBreakpointSpec::new(4).with_hit_condition("2")]
    );
    assert!(state.active_doc().unwrap().breakpoints.get(2).unwrap().needs_review());
    assert!(!state.dap_host.has_session());
    state.toggle_breakpoints_active();
    fs::write(&a, "replaced").unwrap();
    state.toggle_breakpoints_active();
    assert!(!state.debug_breakpoints().contains_key(&a));
    state.toggle_breakpoints_active();
    let other = base.join("other");
    fs::create_dir(&other).unwrap();
    state.workspace_root = Some(other);
    state.switch_breakpoint_workspace(false);
    assert!(!state.debug.breakpoints.deactivated);
}

#[test]
fn closed_files_survive_restart_and_expressions_stay_disabled_until_reviewed() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let mut first = project(&base);
    let path = source(&base, "a/main.txt");
    let id = set_point(&mut first, &path, 0, Breakpoint::Line);
    let doc = first.active_doc_mut().unwrap();
    doc.breakpoints.set(1, Mode::HitCount.validate("4").unwrap());
    doc.breakpoints.set(2, Breakpoint::Condition("α > 0".into()));
    doc.breakpoints.set(3, Breakpoint::Log("value={α} ".into()));
    first.close_tab(id);
    assert!(!first.has_breakpoint_editor(&path));
    assert_eq!(first.debug_breakpoints()[&path].len(), 4);
    let profile = store(&first);
    assert!(profile.starts_with(base.join("data")));
    let saved = fs::read_to_string(&profile).unwrap();
    assert!(saved.contains("a/main.txt"));
    assert!(!saved.contains("project") && !saved.contains("three"));
    assert_eq!(fs::read_dir(base.join("project")).unwrap().count(), 1);
    drop(first);

    let mut state = project(&base);
    assert!(!state.has_breakpoint_editor(&path));
    let enabled = [DapBreakpointSpec::new(1), DapBreakpointSpec::new(2).with_hit_condition("4")];
    assert_eq!(state.debug_breakpoints()[&path], enabled);
    state.open_saved_breakpoint(&path, 2).unwrap();
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.breakpoints.get(2), Some(&Breakpoint::PendingCondition("α > 0".into())));
    assert_eq!(doc.breakpoints.get(3), Some(&Breakpoint::PendingLog("value={α} ".into())));
    assert_eq!(state.debug_breakpoints()[&path], enabled);
    review(&mut state, 2);
    state.close_tab(state.active_tab.unwrap());
    let sent = state.debug_breakpoints();
    assert_eq!(sent[&path].len(), 3);
    assert_eq!(sent[&path][2], DapBreakpointSpec::new(3).with_condition("α > 0"));
    state.remove_saved_breakpoint(&path, 2);
    state.remove_saved_breakpoint(&path, 0);
    let mut restored = project(&base);
    assert_eq!(restored.debug_breakpoints()[&path], [enabled[1].clone()]);
    restored.clear_all_breakpoints();
    assert!(project(&base).debug_breakpoints().is_empty());
    assert!(!state.dap_host.has_session());
}

#[test]
fn dirty_close_uses_saved_rows_and_rename_rebinds_open_and_closed_sources() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let mut state = project(&base);
    let old = source(&base, "a/file.txt");
    let other = source(&base, "a/other.txt");
    let id = set_point(&mut state, &old, 1, Breakpoint::Line);
    state.active_doc_mut().unwrap().insert_line_above();
    assert_eq!(state.debug_breakpoints()[&old], [DapBreakpointSpec::new(3)]);
    state.close_tab(id);
    assert_eq!(state.debug_breakpoints()[&old], [DapBreakpointSpec::new(2)]);
    let id = set_point(&mut state, &other, 2, Breakpoint::Line);
    state.active_doc_mut().unwrap().insert_line_above();
    state.rename_explorer_entry(&base.join("project/a"), "b").unwrap();
    let closed = base.join("project/b/file.txt");
    let moved = base.join("project/b/other.txt");
    let sent = state.debug_breakpoints();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[&closed], [DapBreakpointSpec::new(2)]);
    assert_eq!(sent[&moved], [DapBreakpointSpec::new(4)]);
    let dest = base.join("project/new.txt");
    assert!(state.save_tab_as(id, dest.clone()));
    state.close_tab(id);
    let restored = project(&base).debug_breakpoints();
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[&closed], [DapBreakpointSpec::new(2)]);
    assert_eq!(restored[&dest], [DapBreakpointSpec::new(4)]);
}

#[test]
fn recovery_requires_exact_draft_and_undo_restores_the_disk_markers() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let mut state = project(&base);
    crate::session::begin(&mut state);
    let path = source(&base, "test.txt");
    set_point(&mut state, &path, 1, Breakpoint::Line);
    state.active_doc_mut().unwrap().insert_line_above();
    set_point(&mut state, &path, 0, Breakpoint::Log("draft {x}".into()));
    state.checkpoint_breakpoints(true);
    crate::session::save(&state).unwrap();
    drop(state);

    let mut restored = project(&base);
    crate::session::begin(&mut restored);
    let doc = restored.active_doc_mut().unwrap();
    assert!(doc.is_dirty());
    assert_eq!(doc.breakpoints.get(0), Some(&Breakpoint::PendingLog("draft {x}".into())));
    assert_eq!(doc.breakpoints.get(2), Some(&Breakpoint::Line));
    assert!(doc.undo());
    assert_eq!(doc.breakpoints.len(), 1);
    assert!(doc.breakpoints.contains(&1));
    assert!(doc.redo());
    assert!(doc.breakpoints.contains(&2));
    doc.insert_line_above();
    // A newer text backup cannot accidentally use older, shifted markers.
    crate::session::save(&restored).unwrap();
    drop(restored);
    let mut again = project(&base);
    crate::session::begin(&mut again);
    let doc = again.active_doc_mut().unwrap();
    assert!(doc.breakpoints.is_empty());
    assert!(doc.undo());
    assert!(doc.breakpoints.contains(&1));
}

#[test]
fn removing_one_of_two_identical_points_after_hot_exit_survives_undo_redo_and_discard() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let mut first = project(&base);
    crate::session::begin(&mut first);
    let path = source(&base, "restore.txt");
    set_point(&mut first, &path, 0, Breakpoint::Line);
    set_point(&mut first, &path, 1, Breakpoint::Line);
    first.active_doc_mut().unwrap().insert_line_above();
    first.checkpoint_breakpoints(true);
    crate::session::save(&first).unwrap();
    drop(first);

    let mut state = project(&base);
    crate::session::begin(&mut state);
    let doc = state.active_doc_mut().unwrap();
    assert!(doc.breakpoints.contains(&1) && doc.breakpoints.contains(&2));
    doc.toggle_breakpoint(1);
    state.sync_breakpoints_for_file(&path);
    let doc = state.active_doc_mut().unwrap();
    assert!(doc.undo());
    assert!(doc.breakpoints.contains(&1) && !doc.breakpoints.contains(&0));
    assert!(doc.redo());
    assert!(doc.breakpoints.contains(&2) && !doc.breakpoints.contains(&1));
    state.close_tab(state.active_tab.unwrap());
    assert_eq!(project(&base).debug_breakpoints()[&path], [DapBreakpointSpec::new(2)]);
}

#[test]
fn stale_sources_and_changed_profile_do_not_get_overwritten_or_sent() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let mut first = project(&base);
    let mut second = project(&base);
    let path = source(&base, "main.txt");
    let id = set_point(&mut first, &path, 0, Breakpoint::Line);
    first.close_tab(id);
    let file = store(&first);
    let saved = fs::read(&file).unwrap();
    set_point(&mut second, &path, 1, Breakpoint::Line);
    assert!(second.debug.breakpoints.catalog.warning.is_some());
    assert_eq!(fs::read(&file).unwrap(), saved);
    fs::write(&path, "eno\ntwo\nthree\nfour\n").unwrap();
    assert!(first.debug_breakpoints().is_empty());
    assert!(first.open_saved_breakpoint(&path, 0).is_none());
    let id = first.open_file(&path).unwrap();
    assert!(first.active_doc().unwrap().breakpoints.is_empty());
    first.checkpoint_breakpoints(false);
    first.close_tab(id);
    assert_eq!(fs::read(&file).unwrap(), saved);
    source(&base, "main.txt");
    assert_eq!(first.debug_breakpoints()[&path], [DapBreakpointSpec::new(1)]);

    let mut invalid: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    invalid["files"][0]["path"] = "../outside.txt".into();
    let bytes = serde_json::to_vec(&invalid).unwrap();
    fs::write(&file, &bytes).unwrap();
    let mut damaged = project(&base);
    assert!(damaged.debug.breakpoints.catalog.warning.is_some());
    assert!(damaged.debug_breakpoints().is_empty());
    set_point(&mut damaged, &path, 3, Breakpoint::Line);
    assert_eq!(fs::read(&file).unwrap(), bytes);
}

#[test]
fn folders_profiles_and_review_state_are_separate() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let mut state = project(&base);
    let a = source(&base, "main.txt");
    let b = source(&base.join("other"), "main.txt");
    let folders =
        vec![(base.join("project"), "a".into()), (base.join("other/project"), "b".into())];
    let file = base.join("sample.code-workspace");
    fs::write(&file, r#"{"breakpoints":[{"condition":"never()"}]}"#).unwrap();
    set_point(&mut state, &a, 0, Breakpoint::Condition("x".into()));
    let single = store(&state);
    state.active_doc_mut().unwrap().delete_lines();
    state.folders = folders.clone();
    state.workspace_file = Some(file.clone());
    state.switch_breakpoint_workspace(true);
    assert!(state.active_doc_mut().unwrap().undo());
    assert!(state.active_doc().unwrap().breakpoints.get(0).unwrap().needs_review());
    let multi = store(&state);
    assert_ne!(single, multi);
    set_point(&mut state, &b, 1, Breakpoint::Line);
    assert_eq!(state.debug_breakpoints().len(), 1);
    state.folders.reverse();
    assert_eq!(store(&state), multi);
    state.workspace_file = None;
    state.folders.clear();
    state.switch_breakpoint_workspace(false);
    assert!(state.active_doc().unwrap().breakpoints.is_empty());
    assert!(state.debug_breakpoints().is_empty());

    let mut other = app(&base.join("other-profile"));
    other.folders = folders.clone();
    other.workspace_file = Some(file.clone());
    other.workspace_root = Some(base.join("project"));
    other.switch_breakpoint_workspace(false);
    assert!(other.debug_breakpoints().is_empty());
    let mut restored = app(&base);
    restored.folders = folders;
    restored.workspace_file = Some(file);
    restored.workspace_root = Some(base.join("project"));
    restored.switch_breakpoint_workspace(false);
    assert_eq!(restored.debug_breakpoints()[&b], [DapBreakpointSpec::new(2)]);
    assert!(restored.debug.breakpoints.catalog.files[&a].points.get(0).unwrap().needs_review());
}

#[cfg(unix)]
#[test]
fn linked_profile_and_redirected_source_are_rejected() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let mut state = project(&base);
    let path = source(&base, "sub/main.txt");
    let id = set_point(&mut state, &path, 0, Breakpoint::Line);
    state.close_tab(id);
    let file = store(&state);
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o077, 0);
    fs::rename(base.join("project/sub"), base.join("outside")).unwrap();
    symlink(base.join("outside"), base.join("project/sub")).unwrap();
    assert!(state.debug_breakpoints().is_empty());
    let copied = base.join("profile-backup");
    fs::rename(&file, &copied).unwrap();
    symlink(&copied, &file).unwrap();
    let bytes = fs::read(&copied).unwrap();
    state.clear_all_breakpoints();
    assert!(state.debug.breakpoints.catalog.warning.is_some());
    assert_eq!(fs::read(copied).unwrap(), bytes);
}

#[test]
fn real_debugpy_closed_restored_conditions_and_live_removal() {
    if std::env::var("VSRUSTIUM_TEST_DEBUGPY").as_deref() != Ok("1") {
        return;
    }
    let temp = tempfile::Builder::new().prefix("restored points ").tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let mut first = project(&base);
    let root = base.join("project");
    let path = root.join("main.py");
    fs::write(
        &path,
        r#"from pathlib import Path
for i in range(5):
    current = i
    Path("step").write_text(str(i))
Path("done").touch()
"#,
    )
    .unwrap();
    let id = set_point(&mut first, &path, 2, Breakpoint::Log("step {i}".into()));
    first.active_doc_mut().unwrap().breakpoints.set(3, Breakpoint::Condition("i == 2".into()));
    first.active_doc_mut().unwrap().breakpoints.insert(4);
    first.close_tab(id);
    drop(first);

    let mut state = project(&base);
    assert_eq!(state.debug_breakpoints()[&path], [DapBreakpointSpec::new(5)]);
    state.open_saved_breakpoint(&path, 2).unwrap();
    review(&mut state, 2);
    review(&mut state, 3);
    state.close_tab(state.active_tab.unwrap());
    assert!(!state.has_breakpoint_editor(&path));
    state.launch_debug_target(
        crate::launch::adapter("debugpy").unwrap(),
        DapLaunchConfig {
            name: "Saved markers".into(),
            program: path.clone(),
            cwd: Some(root.clone()),
            args: vec![],
            stop_on_entry: false,
            env: vec![],
        },
        None,
    );
    let session = state.dap_host.session().expect("debugpy-adapter must be on PATH");
    let stopped = |state: &VsrAppState, line| {
        state.debug.dap_state == Some(DapState::Stopped)
            && state.debug.stack_frames.first().is_some_and(|frame| frame.line == line)
    };
    wait(&mut state, |state| stopped(state, 4) || !state.dap_host.has_session());
    assert!(stopped(&state, 4), "{}", state.debug.console_lines.join("\n"));
    assert_eq!(fs::read_to_string(root.join("step")).unwrap(), "1");
    assert!(state.debug.console_lines.iter().any(|s| s.contains("step 2")));
    let id = state.open_file(&path).unwrap();
    state.close_tab(id);
    state.remove_saved_breakpoint(&path, 4);
    state.clear_all_breakpoints();
    state.debug_control("continue");
    wait(&mut state, |state| {
        (!state.dap_host.has_session() && std::sync::Arc::strong_count(&session) == 1)
            || stopped(state, 5)
    });
    assert_eq!(state.runtime.block_on(session.state()), DapState::Terminated);
    assert!(root.join("done").exists(), "{}", state.debug.console_lines.join("\n"));
    assert!(project(&base).debug_breakpoints().is_empty());
}
