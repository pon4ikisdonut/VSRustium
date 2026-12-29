use super::*;
use serde_json::json;
use std::fs;

fn project() -> (tempfile::TempDir, Workspace) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("root");
    fs::create_dir_all(root.join(".vscode")).unwrap();
    let workspace = Workspace {
        folders: vec![(root, "Root".into())],
        workspace_file: None,
        file: None,
        route: None,
    };
    (temp, workspace)
}

fn write(root: &Path, document: Value) {
    fs::write(root.join(".vscode/tasks.json"), document.to_string()).unwrap();
}

#[test]
fn parallel_review_preserves_each_command_and_separates_the_final_step() {
    let (_temp, mut workspace) = project();
    let root = &workspace.folders[0].0;
    write(
        root,
        json!({"version":"2.0.0","type":"process","tasks":[
            {"label":"Build","group":"build","dependsOn":["A","B"],"dependsOrder":"parallel",
             "command":"link","problemMatcher":"$gcc"},
            {"label":"A","command":"compile","args":["one file",""],"problemMatcher":[]},
            {"label":"B","command":"compile","args":["two files"],"options":{"env":{"ID":"two"}}}
        ]}),
    );
    let mut picker = Picker::load(&workspace, Group::Build, || false).unwrap();
    assert!(picker.approved().is_none());
    picker.trusted = true;
    let plan = picker.approved().unwrap();
    assert_eq!(plan.parallel, 2);
    assert_eq!(plan.steps.len(), 3);
    let ctx = egui::Context::default();
    let output = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| picker::review(ui, &plan));
    });
    let labels: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    for label in [
        "Build · 2 commands in parallel",
        "Parallel 1/2  A",
        "Parallel 2/2  B",
        "After all succeed  Build",
        r#""compile" ["one file", ""]"#,
        r#""compile" ["two files"]"#,
        r#""ID" = "two""#,
        r#""link" []"#,
    ] {
        assert!(labels.contains(&label), "{labels:?}");
    }

    let route = crate::containers::fixture_route(root);
    workspace.route = Some(route.clone());
    let folder = Arc::new(TaskFolder { route, path: "/project".into() });
    picker.set_target(&workspace, Destination::Ready(folder));
    assert!(matches!(&picker.preview, Err(e) if e.contains("host")));
    assert!(!picker.trusted && picker.approved().is_none());
}

#[test]
fn parallel_groups_are_explicit_bounded_and_limited_to_foreground_tasks() {
    let (_temp, workspace) = project();
    let root = &workspace.folders[0].0;
    let valid = json!({"version":"2.0.0","type":"process","tasks":[
        {"label":"Build","group":"build","dependsOn":["A","B","C","D"],"dependsOrder":"parallel"},
        {"label":"A","command":"a"}, {"label":"B","command":"b"}, {"label":"C","command":"c"},
        {"label":"D","command":"d"}, {"label":"E","command":"e"}
    ]});
    write(root, valid.clone());
    let group = Picker::load(&workspace, Group::Build, || false).unwrap().preview.unwrap();
    assert_eq!(group.steps.len(), 4);
    assert_eq!(group.parallel, 4);
    for (index, key, value, reason) in [
        (0, "dependsOn", json!("A"), "2 to 4"),
        (0, "dependsOn", json!(["A", "B", "C", "D", "E"]), "2 to 4"),
        (0, "dependsOn", json!(["A", "A"]), "Duplicate"),
        (0, "dependsOn", json!(["A", "Build"]), "cycle"),
        (1, "dependsOn", json!("Build"), "cycle"),
        (2, "isWatching", json!(true), "Background"),
        (3, "isBackground", json!(true), "Background"),
        (4, "problemMatcher", json!("$gcc"), "problemMatcher"),
    ] {
        let mut document = valid.clone();
        document["tasks"][index][key] = value;
        write(root, document);
        let picker = Picker::load(&workspace, Group::Build, || false).unwrap();
        let Err(error) = picker.preview else { panic!("Accepted {key}") };
        assert!(error.contains(reason), "{error}");
    }
    let mut inherited = valid;
    inherited["dependsOrder"] = json!("parallel");
    inherited["tasks"][0].as_object_mut().unwrap().remove("dependsOrder");
    write(root, inherited);
    let picker = Picker::load(&workspace, Group::Build, || false).unwrap();
    assert!(matches!(picker.preview, Err(e) if e.contains("selected task")));
}

#[test]
fn nested_parallel_review_shows_sequence_barriers_joins_and_shared_steps_once() {
    let (_temp, workspace) = project();
    let root = &workspace.folders[0].0;
    let mut document = json!({"version":"2.0.0","type":"process","tasks":[
        {"label":"Build","group":"build","dependsOn":["prep","compile","package"],
         "dependsOrder":"sequence","command":"publish","problemMatcher":"$gcc"},
        {"label":"prep","command":"prep"},
        {"label":"compile","dependsOn":["assets","api"],"dependsOrder":"parallel","command":"link"},
        {"label":"assets","dependsOn":["js","css"],"dependsOrder":"parallel"},
        {"label":"js","command":"js","dependsOn":"shared"},
        {"label":"css","command":"css","dependsOn":"shared"},
        {"label":"api","command":"api","dependsOn":"shared"},
        {"label":"shared","command":"shared"},
        {"label":"package","command":"package"}
    ]});
    write(root, document.clone());
    let mut picker = Picker::load(&workspace, Group::Build, || false).unwrap();
    assert!(picker.approved().is_none());
    picker.trusted = true;
    let plan = picker.approved().unwrap();
    assert!(plan.nested());
    assert_eq!(plan.parallel, 7);
    assert_eq!(
        plan.steps.iter().map(|t| t.executable.as_str()).collect::<Vec<_>>(),
        ["prep", "shared", "js", "css", "api", "link", "package", "publish"]
    );
    assert_eq!(plan.after, [vec![], vec![0], vec![1], vec![1], vec![1], vec![2, 3, 4], vec![5]]);
    let ctx = egui::Context::default();
    let output = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| picker::review(ui, &plan));
    });
    let labels: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    for label in [
        "Build · 8 steps · up to 4 at once",
        "Ready at start",
        "2/8  shared",
        "Wait for steps  3, 4, 5",
        "After all succeed  Build",
    ] {
        assert!(labels.contains(&label), "{labels:?}");
    }

    // The first task was resolved before encountering any parallel children.
    document["tasks"][1]["problemMatcher"] = json!("$gcc");
    write(root, document);
    let picker = Picker::load(&workspace, Group::Build, || false).unwrap();
    assert!(matches!(picker.preview, Err(e) if e.contains("prep") && e.contains("problemMatcher")));
}

#[test]
fn nested_parallel_accepts_exactly_64_nodes_including_the_final_command() {
    let (_temp, workspace) = project();
    let root = &workspace.folders[0].0;
    let mut tasks = vec![json!({"label":"Build","group":"build","command":"finish",
        "dependsOrder":"parallel","dependsOn":["step61","step62"]})];
    for i in 0..63 {
        let mut task = json!({"label":format!("step{i}"),"command":"compile"});
        if i >= 2 {
            task["dependsOn"] = json!(format!("step{}", i - 2));
        }
        tasks.push(task);
    }
    write(root, json!({"version":"2.0.0","type":"process","tasks":tasks}));
    let plan = Picker::load(&workspace, Group::Build, || false).unwrap().preview.unwrap();
    assert_eq!(plan.parallel, 63);
    assert_eq!(plan.steps.len(), 64);
    assert!(plan.after[0].is_empty() && plan.after[31].is_empty());
    assert_eq!(plan.after[62], [61]);
    tasks[0]["dependsOn"] = json!(["step63", "step62"]);
    tasks.push(json!({"label":"step63","command":"compile","dependsOn":"step61"}));
    write(root, json!({"version":"2.0.0","type":"process","tasks":tasks}));
    let picker = Picker::load(&workspace, Group::Build, || false).unwrap();
    assert!(matches!(picker.preview, Err(e) if e.contains("at most 64")));
}

#[test]
fn nested_parallel_merges_late_constraints_and_refuses_conflicting_sequences() {
    let (_temp, workspace) = project();
    let root = &workspace.folders[0].0;
    let mut document = json!({"version":"2.0.0","type":"process","tasks":[
        {"label":"Build","group":"build","dependsOrder":"parallel","dependsOn":["b","forward"]},
        {"label":"forward","dependsOn":["a","b"],"dependsOrder":"sequence"},
        {"label":"reverse","dependsOn":["b","a"],"dependsOrder":"sequence"},
        {"label":"a","command":"a"}, {"label":"b","command":"b"}
    ]});
    write(root, document.clone());
    let plan = Picker::load(&workspace, Group::Build, || false).unwrap().preview.unwrap();
    assert_eq!(plan.steps[0].label, "a");
    assert_eq!(plan.steps[1].label, "b");
    assert_eq!(plan.after, [vec![], vec![0]]);
    document["tasks"][0]["dependsOn"] = json!(["reverse", "forward"]);
    write(root, document);
    let mut picker = Picker::load(&workspace, Group::Build, || false).unwrap();
    assert!(matches!(&picker.preview, Err(e) if e.contains("cycle") && e.contains("sequence")));
    picker.trusted = true;
    assert!(picker.approved().is_none());
}

#[test]
fn build_group_collects_hidden_steps_once_in_the_selected_root_and_reviews_every_argument() {
    let (_temp, mut workspace) = project();
    let first = workspace.folders[0].0.clone();
    let second = first.parent().unwrap().join("sibling");
    fs::create_dir_all(second.join(".vscode")).unwrap();
    workspace.folders.push((second.clone(), "Tools".into()));
    workspace.file = Some(second.join("work.rs"));
    for (root, command) in [(&first, "other"), (&second, "right")] {
        write(
            root,
            json!({
                "version":"2.0.0","type":"process",
                "options":{"env":{"FOLDER":"${workspaceFolder}"}},
                "tasks":[
                    {"label":"All","group":"build","dependsOn":["left","right"],"dependsOrder":"sequence"},
                    {"label":"left","command":"check","dependsOn":"shared","args":["${relativeFile}",""]},
                    {"label":"right","command":"bundle","dependsOn":["shared"],"args":["space here","a\"b"]},
                    {"label":"shared","command":command,"args":["prepare"],"options":{"env":{"STEP":"first"}}}
                ]
            }),
        );
    }
    let mut picker = Picker::load(&workspace, Group::Build, || false).unwrap();
    assert_eq!(picker.visible, [0, 1]);
    assert_eq!(picker.selected, Some(1));
    assert!(picker.approved().is_none());
    picker.trusted = true;
    let plan = picker.approved().unwrap();
    assert_eq!(plan.root, second);
    assert_eq!(plan.source.path, second.join(".vscode/tasks.json"));
    assert_eq!(plan.label, "All");
    assert_eq!(
        plan.steps.iter().map(|task| task.executable.as_str()).collect::<Vec<_>>(),
        ["right", "check", "bundle"]
    );
    assert_eq!(plan.steps[1].args, ["work.rs", ""]);
    for task in &plan.steps {
        assert_eq!(task.cwd.canonicalize().unwrap(), second);
        assert!(task
            .env
            .iter()
            .any(|(key, value)| key == "FOLDER"
                && Path::new(value).canonicalize().unwrap() == second));
    }
    let ctx = egui::Context::default();
    let output = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| picker::review(ui, &plan));
    });
    let labels = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let root = format!("Workspace folder  {}", second.display());
    assert!(labels.contains(&root.as_str()), "{labels:?}");
    for step in &plan.steps {
        let command = format!("{:?} {:?}", step.executable, step.args);
        assert!(labels.contains(&command.as_str()), "{labels:?}");
    }
    assert!(labels.contains(&r#""STEP" = "first""#));
    picker.select(&workspace, 0);
    assert!(picker.approved().is_none());
    assert_eq!(picker.preview.unwrap().steps[0].executable, "other");
}

#[test]
fn workspace_dependencies_stay_in_the_workspace_source_and_default_to_its_first_folder() {
    let (temp, mut workspace) = project();
    let root = &workspace.folders[0].0;
    write(
        root,
        json!({"version":"2.0.0","tasks":[
            {"label":"compile","type":"process","command":"folder-only"}
        ]}),
    );
    let path = temp.path().join("team.code-workspace");
    fs::write(
        &path,
        r#"{
        "tasks":{"type":"process","tasks":[
            {"label":"run","command":"run","dependsOn":"compile","group":"build"},
            {"label":"compile","command":"workspace-only"}
        ]}
    }"#,
    )
    .unwrap();
    workspace.workspace_file = Some(path.clone());
    let plan = Picker::load(&workspace, Group::Build, || false).unwrap().preview.unwrap();
    assert_eq!(plan.steps.len(), 2);
    assert_eq!(plan.steps[0].executable, "workspace-only");
    assert_eq!(plan.steps[0].cwd.canonicalize().unwrap(), *root);
    fs::write(
        path,
        r#"{"tasks":{"tasks":[{"label":"run","group":"build","dependsOn":"compile"}]}}"#,
    )
    .unwrap();
    let preview = Picker::load(&workspace, Group::Build, || false).unwrap().preview;
    assert!(matches!(preview, Err(e) if e.contains("Unknown dependency")));
}

#[test]
fn cycles_invalid_order_unknown_labels_and_unsupported_steps_invalidate_the_entire_plan() {
    let (_temp, workspace) = project();
    let root = &workspace.folders[0].0;
    for (dependency, marker) in [
        (json!({"label":"bad","dependsOn":"all"}), "cycle"),
        (json!({"label":"bad","dependsOn":"bad"}), "cycle"),
        (json!({"label":"bad","dependsOn":"missing"}), "Unknown dependency"),
        (json!({"label":"bad","dependsOn":["ok","ok"],"dependsOrder":"sequence"}), "Duplicate"),
        (json!({"label":"bad","dependsOn":["ok","other"]}), "sequence"),
        (json!({"label":"bad","dependsOn":["ok","all"],"dependsOrder":"parallel"}), "cycle"),
        (json!({"label":"bad","dependsOn":"ok","dependsOrder":false}), "sequence"),
        (json!({"label":"bad","dependsOn":[]}), "non-empty"),
        (json!({"label":"bad","dependsOn":[{"label":"ok"}]}), "literal"),
        (json!({"label":"bad","dependsOn":"${command:other}"}), "literal"),
        (json!({"label":"bad","command":"work","isBackground":true}), "Background"),
        (json!({"label":"bad","command":"work","options":{"shell":{}}}), "shell"),
        (json!({"label":"bad","type":"npm","dependsOn":"ok"}), "Unsupported"),
        (json!({"label":"bad","command":"work","args":["${command:other}"]}), "Unsupported"),
    ] {
        write(
            root,
            json!({"version":"2.0.0","type":"process","tasks":[
                {"label":"all","dependsOn":["ok","bad"],"dependsOrder":"sequence"},
                {"label":"ok","command":"first"},
                {"label":"other","command":"other"},
                dependency
            ]}),
        );
        let mut picker = Picker::load(&workspace, Group::All, || false).unwrap();
        picker.trusted = true;
        assert!(picker.approved().is_none());
        let Err(error) = picker.preview else { panic!("Plan was accepted") };
        assert!(error.contains(marker), "Expected {marker} in {error}");
    }
    write(
        root,
        json!({"version":"2.0.0","tasks":[
            {"label":"all","group":"build","dependsOn":"duplicate"},
            {"label":"duplicate","command":"one"},
            {"label":"duplicate","command":"two"}
        ]}),
    );
    assert!(
        matches!(Picker::load(&workspace, Group::Build, || false), Err(e) if e.contains("Duplicate"))
    );
}

#[test]
fn deep_chains_and_inherited_argument_expansion_are_bounded() {
    let (_temp, workspace) = project();
    let root = &workspace.folders[0].0;
    let tasks: Vec<_> = (0..80)
        .map(|i| {
            json!({
                "label":format!("step{i}"),"dependsOn":format!("step{}",i + 1)
            })
        })
        .collect();
    write(root, json!({"version":"2.0.0","tasks":tasks}));
    let picker = Picker::load(&workspace, Group::All, || false).unwrap();
    assert!(matches!(picker.preview, Err(e) if e.contains("at most")));
    let mut tasks = vec![json!({"label":"last","command":"run"})];
    for i in 0..8 {
        tasks.push(json!({"label":i.to_string(),"command":"run","dependsOn":tasks.last().unwrap()["label"]}));
    }
    tasks.reverse();
    write(
        root,
        json!({"version":"2.0.0","type":"process","args":["x".repeat(600_000)],"tasks":tasks}),
    );
    let picker = Picker::load(&workspace, Group::All, || false).unwrap();
    assert!(matches!(picker.preview, Err(e) if e.contains("4 MiB")));
}

#[test]
fn every_container_step_uses_linux_overrides_and_rerun_requires_the_same_route_and_a_new_probe() {
    let (_temp, mut workspace) = project();
    let root = &workspace.folders[0].0;
    write(
        root,
        json!({"version":"2.0.0","type":"process","tasks":[
            {"label":"run","command":"host","dependsOn":"missing",
             "linux":{"command":"container","dependsOn":"prepare"}},
            {"label":"prepare","command":"host-prep","linux":{"command":"prep"},
             "args":["${workspaceFolder}"],"options":{"env":{"KEY":"container-only"}}}
        ]}),
    );
    let route = crate::containers::fixture_route(root);
    workspace.route = Some(route.clone());
    let folder = Arc::new(TaskFolder { route: route.clone(), path: "/project".into() });
    let mut picker = Picker::load(&workspace, Group::All, || false).unwrap();
    picker.set_target(&workspace, Destination::Ready(folder));
    picker.trusted = true;
    let plan = picker.approved().unwrap();
    assert_eq!(plan.steps[0].args, ["/project"]);
    assert_eq!(plan.steps[0].executable, "prep");
    assert_eq!(plan.steps[1].executable, "container");
    let mut changed = route.clone();
    changed.id = "f".repeat(64);
    for step in &plan.steps {
        assert!(step.terminal_options(None).is_err());
        assert!(step.terminal_options(Some(&changed)).is_err());
        let options = step.terminal_options(Some(&route)).unwrap();
        assert!(options.env.is_empty());
        assert!(options.args.contains(&route.id));
    }
    let previous = runner::LastTask::capture(&workspace, &plan);
    previous.select(&mut picker, &workspace).unwrap();
    assert!(matches!(picker.target, Destination::Probe));
    assert!(!picker.trusted && picker.approved().is_none());
    workspace.route = Some(changed);
    assert!(previous.select(&mut picker, &workspace).is_err());
    workspace.route = None;
    assert!(previous.select(&mut picker, &workspace).is_err());
    assert!(!picker.target.on_host());
}
