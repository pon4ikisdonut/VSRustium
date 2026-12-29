use super::*;
use std::fs;
use vsr_lsp::{ExtensionRegistry, ExtensionSource};

fn folder(root: &Path, name: &str, text: &str) -> (PathBuf, String) {
    let dir = root.join(name);
    fs::create_dir_all(dir.join(".vscode")).unwrap();
    fs::write(dir.join(".vscode/extensions.json"), text).unwrap();
    (dir, name.to_owned())
}

#[test]
fn jsonc_sources_merge_by_id_and_exclusions_apply_across_folders() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("team.code-workspace");
    fs::write(
        &workspace,
        r#"{
        // Ignore the unrelated root key and arbitrary workspace settings.
        "recommendations":["ignore.me"],
        "extensions": {
            "recommendations": ["Demo.Palette","tools.run","tools.hidden",],
            "unwantedRecommendations": ["DEMO.blocked"],
        }
    }"#,
    )
    .unwrap();
    let backend = folder(temp.path(), "Backend", "\u{feff}{\"recommendations\":[\"demo.palette\", \"Demo.Palette\", \"demo.blocked\", \"Tests.rust\"]}");
    let frontend = folder(
        temp.path(),
        "Фронт",
        r#"{
        "recommendations":["tools.RUN", "web.css"],
        "unwantedRecommendations":["TOOLS.Hidden","tests.rust"]
    }"#,
    );
    let list = List::collect(Some(workspace), vec![backend, frontend], || false);
    assert!(list.warnings.is_empty(), "{:?}", list.warnings);
    assert_eq!(list.entries.keys().collect::<Vec<_>>(), ["demo.palette", "tools.run", "web.css"]);
    let palette = &list.entries["demo.palette"];
    assert_eq!(palette.id, "Demo.Palette");
    assert_eq!(palette.origins.len(), 2);
    assert_eq!(palette.origins[0].name, "Workspace");
    assert_eq!(palette.origins[1].name, "Backend");
    assert_eq!(list.entries["tools.run"].origins[1].name, "Фронт");
    assert!(list.entries["web.css"].origins[0].path.ends_with("Фронт/.vscode/extensions.json"));
    let blocked = &list.conflicts["demo.blocked"];
    assert_eq!(blocked.requested.origins[0].name, "Backend");
    assert!(blocked.excluded_by[0].workspace);
    assert!(blocked.excluded_by[0].path.ends_with("team.code-workspace"));
    let hidden = &list.conflicts["tools.hidden"];
    assert!(hidden.requested.origins[0].workspace);
    assert_eq!(hidden.excluded_by[0].name, "Фронт");
    assert_eq!(list.conflicts.len(), 3);
    let registry = ExtensionRegistry::new();
    assert_eq!(list.visible(&registry, "web")[0].id, "web.css");
    assert_eq!(list.visible(&registry, "@id:demo.palette")[0].id, "Demo.Palette");
    assert!(list.visible(&registry, "@installed").is_empty());
}

#[test]
fn conflicts_keep_exact_sources_and_reject_padded_ids_on_both_sides() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("team.code-workspace");
    fs::write(
        &workspace,
        r#"{"extensions":{
        "recommendations":["Demo.Valid","Bad.trim ", "demo.cr\r","a.b\u202e", "A.X"],
        "unwantedRecommendations":[" demo.valid", "DEMO.VALID\r", "a.x", "a.x", "only.hidden"]
    }}"#,
    )
    .unwrap();
    let (a, _) = folder(temp.path(), "a", r#"{"recommendations":["a.x","A.X"]}"#);
    let (b, _) = folder(temp.path(), "b", r#"{"unwantedRecommendations":["a.X","A.x"]}"#);
    let list = List::collect(
        Some(workspace.clone()),
        vec![(a.clone(), "Workspace".into()), (b.clone(), "Tools\u{202e}".into())],
        || false,
    );
    assert_eq!(list.warnings.len(), 1);
    assert_eq!(list.entries.keys().collect::<Vec<_>>(), ["demo.valid"]);
    assert_eq!(list.conflicts.len(), 1);
    let conflict = &list.conflicts["a.x"];
    let sources = &conflict.requested.origins;
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0].path, workspace);
    assert_eq!(sources[0].label(), "Workspace file");
    assert_eq!(sources[1].path, a.join(".vscode/extensions.json"));
    assert_eq!(sources[1].label(), "Folder · Workspace");
    assert_eq!(conflict.excluded_by.len(), 2);
    assert_eq!(conflict.excluded_by[0].path, workspace);
    assert_eq!(conflict.excluded_by[1].path, b.join(".vscode/extensions.json"));
    assert_eq!(conflict.excluded_by[1].label(), "Folder · Tools\\u{202e}");
    assert!(matches_filter("a.x", "@id:a.x"));
    assert!(!matches_filter("a.x", "@id:a"));
}

#[test]
fn recommendation_snapshot_reuses_reads_until_profile_project_or_refresh_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.folders = vec![folder(root, "first", "{}")];
    let ctx = egui::Context::default();
    let sample = |state: &VsrAppState, refresh| {
        let mut current = None;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                current = Some(snapshot(state, ui, refresh));
            });
        });
        current.unwrap()
    };
    let first = sample(&state, false);
    for _ in 0..5 {
        assert!(Arc::ptr_eq(&first, &sample(&state, false)));
    }
    let refreshed = sample(&state, true);
    assert!(!Arc::ptr_eq(&first, &refreshed));
    state.paths.data_dir = root.join("profile-two");
    let profile = sample(&state, false);
    assert!(!Arc::ptr_eq(&profile, &refreshed));
    state.workspace_file = Some(root.join("new.code-workspace"));
    let saved = sample(&state, false);
    assert!(!Arc::ptr_eq(&profile, &saved));
    state.folders.push(folder(root, "second", "{}"));
    assert!(!Arc::ptr_eq(&saved, &sample(&state, false)));
    Ok(())
}

#[cfg(unix)]
#[test]
fn recommendations_reject_roots_replaced_by_links_before_refresh() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("project");
    fs::create_dir(&root)?;
    let workspace = root.join("team.code-workspace");
    let (outside, _) = folder(dir.path(), "outside", r#"{"recommendations":["foreign.folder"]}"#);
    fs::write(
        outside.join("team.code-workspace"),
        r#"{"extensions":{"recommendations":["foreign.workspace"]}}"#,
    )?;
    fs::remove_dir(&root)?;
    std::os::unix::fs::symlink(outside, &root)?;
    let mut budget = MAX_FILE;
    assert!(read(&workspace, true, &mut budget).is_err());
    assert!(read(&root.join(".vscode/extensions.json"), false, &mut budget).is_err());
    assert_eq!(budget, MAX_FILE);
    Ok(())
}

#[test]
fn only_local_installs_hide_recommendations_and_uninstall_restores_them() {
    let temp = tempfile::tempdir().unwrap();
    let project = folder(temp.path(), "project", r#"{"recommendations":["Demo.test"]}"#);
    let list = List::collect(None, vec![project], || false);
    let registry_dir = temp.path().join("extensions");
    let package = registry_dir.join("demo.test");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("package.json"),
        r#"{"publisher":"demo","name":"TEST","version":"1.0.0"}"#,
    )
    .unwrap();
    let mut registry = ExtensionRegistry::new();
    registry.scan_dir(&registry_dir, ExtensionSource::VsCodeReadOnly).unwrap();
    assert_eq!(list.visible(&registry, "").len(), 1);
    fs::write(package.join(vsr_lsp::extensions::DISABLED_MARKER), "").unwrap();
    registry.scan_dir(&registry_dir, ExtensionSource::VsRustium).unwrap();
    assert!(!registry.local("demo.test").unwrap().enabled);
    assert!(list.visible(&registry, "").is_empty());
    registry.update_local("demo.test", None);
    assert_eq!(list.visible(&registry, "")[0].id, "Demo.test");
}

#[test]
fn malformed_and_oversized_files_do_not_hide_valid_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let empty = (temp.path().join("empty"), "Empty".to_owned());
    let broken = folder(temp.path(), "Broken", "{");
    let nested = folder(temp.path(), "Nested", r#"{"recommendations":{"bad":"test"}}"#);
    let partial = folder(
        temp.path(),
        "Partial",
        r#"{
        "recommendations":["demo.valid","@id:other.name", "a.b/c", 23,"https://not.a.registry","con.item","demo.very.new"]
    }"#,
    );
    let oversized = folder(temp.path(), "Huge", &" ".repeat(MAX_FILE as usize + 1));
    let healthy = folder(temp.path(), "Healthy", r#"{"recommendations":["ext.other"]}"#);
    let folders = vec![empty, broken, nested, partial, oversized, healthy];
    let cancelled = List::collect(None, folders.clone(), || true);
    assert!(cancelled.entries.is_empty() && cancelled.warnings.is_empty());
    let list = List::collect(None, folders, || false);
    assert_eq!(list.entries.keys().collect::<Vec<_>>(), ["demo.valid", "ext.other"]);
    assert_eq!(list.warnings.len(), 4, "{:?}", list.warnings);
}

#[cfg(unix)]
#[test]
fn do_not_follow_redirected_project_files_or_directories() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let (outside, _) = folder(temp.path(), "outside", r#"{"recommendations":["demo.outside"]}"#);
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir_all(second.join(".vscode")).unwrap();
    symlink(outside.join(".vscode"), first.join(".vscode")).unwrap();
    symlink(outside.join(".vscode/extensions.json"), second.join(".vscode/extensions.json"))
        .unwrap();
    let list = List::collect(None, vec![(first, "a".into()), (second, "b".into())], || false);
    assert!(list.entries.is_empty());
    assert_eq!(list.warnings.len(), 2);
}

#[cfg(unix)]
#[test]
fn workspace_recommendations_reject_link_and_pipe() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("test.code-workspace");
    let target = dir.path().join("other");
    fs::write(&target, r#"{"extensions":{"recommendations":["test.a"]}}"#)?;
    std::os::unix::fs::symlink(target, &path)?;
    let mut budget = MAX_FILE;
    assert!(read(&path, true, &mut budget).is_err());
    fs::remove_file(&path)?;
    rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR)?;
    assert!(read(&path, true, &mut budget).is_err());
    assert_eq!(budget, MAX_FILE);
    Ok(())
}
