use super::*;
use serde_json::json;
use std::fs;

fn write(root: &Path, tasks: Value) {
    fs::create_dir_all(root.join(".vscode")).unwrap();
    let document = json!({"version":"2.0.0", "type":"process", "tasks":tasks});
    fs::write(root.join(".vscode/tasks.json"), format!("\u{feff}// test\r\n{document}")).unwrap();
}

fn project(tasks: Value) -> (tempfile::TempDir, Workspace) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("App tests");
    write(&root, tasks);
    let workspace = Workspace {
        folders: vec![(root, "App".into())],
        workspace_file: None,
        file: None,
        route: None,
    };
    (temp, workspace)
}

fn load(workspace: &Workspace) -> Result<Picker, String> {
    Picker::load(workspace, Group::Test, || false)
}

#[test]
fn test_group_uses_only_the_active_folder_and_its_own_prerequisites() {
    let (_temp, mut workspace) = project(json!([
        {"label":"Check","command":"other","group":{"kind":"test","isDefault":true}},
        {"label":"prepare","command":"wrong"}
    ]));
    let base = workspace.folders[0].0.parent().unwrap();
    let file = base.join("project.code-workspace");
    fs::write(
        &file,
        json!({"tasks":{"tasks":[
            {"label":"Check","command":"global","group":{"kind":"test","isDefault":true}}
        ]}})
        .to_string(),
    )
    .unwrap();
    let root = base.join("Second");
    write(
        &root,
        json!([
            {"label":"prepare","command":"setup","group":"build"},
            {"label":"Smoke","command":"quick","group":"test"},
            {"label":"Check","command":"verify","dependsOn":"prepare",
             "group":{"kind":"test","isDefault":true}}
        ]),
    );
    workspace.workspace_file = Some(file);
    workspace.folders.push((root.clone(), "Second".into()));
    assert!(matches!(load(&workspace), Err(e) if e.contains("Open a file")));
    workspace.file = Some(root.with_extension("other"));
    assert!(load(&workspace).is_err());
    workspace.file = Some(root.join("тест.rs"));
    let mut picker = load(&workspace).unwrap();
    assert_eq!(picker.visible, [0, 1]);
    assert_eq!(picker.selected, Some(1));
    assert!(picker.approved().is_none());
    picker.trusted = true;
    let plan = picker.approved().unwrap();
    assert_eq!(plan.root, root);
    assert_eq!(plan.steps.len(), 2);
    assert_eq!(plan.steps[0].executable, "setup");
    assert_eq!(plan.steps[1].executable, "verify");
    plan.check_step(0).unwrap();
    write(&root, json!([{"label":"Check","command":"other","group":"build"}]));
    assert!(plan.check_step(1).is_err());
    assert!(matches!(load(&workspace), Err(e) if e.contains("No test tasks")));
    write(&root, json!([{"label":"Check","group":"test","dependsOn":"prepare"}]));
    assert!(load(&workspace).unwrap().preview.is_err());
    workspace.folders.push((root.parent().unwrap().to_owned(), "Parent".into()));
    assert!(matches!(load(&workspace), Err(e) if e.contains("multiple folders")));
}

#[test]
fn ambiguous_tests_need_an_explicit_choice_even_after_filtering() {
    for default in [true, false] {
        let group = json!({"kind":"test","isDefault":default});
        let (_temp, workspace) = project(json!([
            {"label":"Unit","command":"first","group":group},
            {"label":"Smoke","command":"second","group":group}
        ]));
        let mut picker = load(&workspace).unwrap();
        let ctx = egui::Context::default();
        let frame = |picker: &mut Picker, events| {
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(!picker.draw(ui, &workspace));
                });
            });
        };
        frame(&mut picker, vec![]);
        assert!(picker.selected.is_none() && picker.preview.is_err());
        picker.trusted = true;
        assert!(picker.approved().is_none());
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut picker, vec![key(egui::Key::ArrowDown)]);
        assert_eq!(picker.selected, Some(0));
        assert!(!picker.trusted);
        picker.trusted = true;
        assert_eq!(picker.approved().unwrap().label, "Unit");
        picker.filter = "smoke".into();
        picker.filter_tasks(&workspace);
        frame(&mut picker, vec![]);
        assert_eq!(picker.visible, [1]);
        assert!(picker.selected.is_none() && !picker.trusted);
        frame(&mut picker, vec![key(egui::Key::ArrowUp)]);
        assert_eq!(picker.preview.unwrap().label, "Smoke");
    }
}

#[test]
fn test_task_target_rechecks_group_and_never_reuses_approval() {
    let (_temp, mut workspace) = project(json!([
        {"label":"Excluded","command":"other","group":"test",(PLATFORM):{"group":"build"}},
        {"label":"Unit","command":"unit","group":"build",(PLATFORM):{"group":"test"}}
    ]));
    let route = crate::containers::fixture_route(&workspace.folders[0].0);
    workspace.route = Some(route.clone());
    let mut picker = load(&workspace).unwrap();
    assert_eq!(picker.visible.len(), 1);
    assert_eq!(picker.preview.as_ref().unwrap().label, "Unit");
    picker.trusted = true;
    picker.set_target(&workspace, Destination::Probe);
    assert!(!picker.trusted && picker.approved().is_none() && picker.preview.is_err());
    assert_eq!(picker.visible.len(), 1);
    let folder = Arc::new(TaskFolder { route, path: "/app".into() });
    picker.set_target(&workspace, Destination::Ready(folder));
    assert!(picker.approved().is_none());
    let container = picker.preview.as_ref().unwrap();
    assert_eq!(container.label, if PLATFORM == "linux" { "Unit" } else { "Excluded" });
    assert!(container.steps[0].container.is_some());
    picker.set_target(&workspace, Destination::Host);
    assert_eq!(picker.preview.unwrap().label, "Unit");
}

#[test]
fn test_task_command_is_review_only_and_rejects_stale_or_dirty_sources() {
    let (temp, workspace) = project(json!([
        {"label":"Unit","command":"never-run","group":"test"}
    ]));
    let root = &workspace.folders[0].0;
    let paths = vsr_core::AppPaths::from_root_dirs(
        temp.path().join("config"),
        temp.path().join("data"),
        temp.path().join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    state.workspace_root = Some(root.clone());
    let ctx = egui::Context::default();
    crate::actions::execute_command(&mut state, &ctx, "workbench.action.tasks.test");
    assert!(is_open(&ctx) && state.overlay == crate::state::Overlay::Tasks);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let out = ctx.run(Default::default(), |ctx| show(&mut state, ctx));
        if out.shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("I trust every step"))
        }) {
            break;
        }
        assert!(is_open(&ctx) && std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(state.terminal_manager.is_empty() && !state.task_runner.busy());
    state.git = Default::default();
    let _ = ctx.run(Default::default(), |ctx| show(&mut state, ctx));
    assert!(!is_open(&ctx) && !state.task_runner.busy());
    let plan = load(&workspace).unwrap().preview.unwrap();
    assert!(plan.launch_blocker(&state).is_none());
    state.open_file(&root.join(".vscode/tasks.json")).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft");
    assert!(plan.launch_blocker(&state).unwrap().contains("Save tasks.json"));
    assert!(state.terminal_manager.is_empty());
}

#[cfg(unix)]
#[test]
fn test_task_shortcut_rejects_a_link_to_another_folders_tasks() {
    let (_temp, mut workspace) = project(json!([
        {"label":"Unit","group":"test","command":"other"}
    ]));
    let root = &workspace.folders[0].0;
    let other = root.with_extension("other");
    fs::create_dir(&other).unwrap();
    std::os::unix::fs::symlink(root.join(".vscode"), other.join(".vscode")).unwrap();
    workspace.folders[0].0 = other;
    assert!(matches!(load(&workspace), Err(e) if e.contains("direct .vscode")));
}
