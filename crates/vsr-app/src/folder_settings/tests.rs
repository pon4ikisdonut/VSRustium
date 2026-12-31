use super::*;

#[test]
fn scrollbar_modes_follow_the_document_folder_and_retain_safe_defaults() -> Result<()> {
    use serde_json::json;
    let mut base = Settings::default();
    let defaults = Options::resolve(&base, None);
    assert_eq!(defaults.horizontal_scrollbar, Scrollbar::Auto);
    assert_eq!(defaults.vertical_scrollbar, Scrollbar::Auto);
    assert!(!defaults.minimap_slider_always);
    Scope::SavedWorkspace.apply(
        &mut base,
        json!({
            "editor.scrollbar.vertical": "visible",
            "editor.scrollbar.horizontal": "hidden",
            "editor.minimap.showSlider": "always"
        }),
    )?;
    let patch = Scope::Folder.patch(json!({
        "editor.scrollbar.vertical": "auto",
        "editor.scrollbar.horizontal": "visible",
        "editor.minimap.showSlider": "mouseover",
        "editor.scrollbar.other": "hidden"
    }))?;
    assert!(!patch.extra.contains_key("editor.scrollbar.other"));
    let local = Options::resolve(&base, Some(&patch));
    assert_eq!(local.vertical_scrollbar, Scrollbar::Auto);
    assert_eq!(local.horizontal_scrollbar, Scrollbar::Visible);
    assert!(!local.minimap_slider_always);
    let unsupported = Scope::Folder.patch(json!({
        "editor.scrollbar.vertical": false, "editor.scrollbar.horizontal": "none",
        "editor.minimap.showSlider": "off"
    }))?;
    for patch in [None, Some(&unsupported)] {
        let inherited = Options::resolve(&base, patch);
        assert_eq!(inherited.vertical_scrollbar, Scrollbar::Visible);
        assert_eq!(inherited.horizontal_scrollbar, Scrollbar::Hidden);
        assert!(inherited.minimap_slider_always);
    }
    Ok(())
}

#[test]
fn inlay_settings_accept_on_off_and_boolean_overrides() {
    use serde_json::json;
    assert!(inlay_setting(None, true));
    for (value, enabled) in
        [(json!("on"), true), (json!(true), true), (json!("off"), false), (json!(false), false)]
    {
        assert_eq!(inlay_setting(Some(&value), !enabled), enabled);
    }
    assert!(!inlay_setting(Some(&json!("unsupported")), false));
}

fn state_in(base: &Path) -> Result<VsrAppState> {
    let mut state = VsrAppState::new(None, crate::LogBuffer::default())?;
    state.paths = vsr_core::AppPaths::from_root_dirs(
        base.join("config"),
        base.join("data"),
        base.join("cache"),
    );
    state.paths.ensure_dirs()?;
    fs::write(
        state.paths.settings_path(),
        r#"{"editor.tabSize":3,"editor.insertSpaces":false,"update.mode":"none"}"#,
    )?;
    Ok(state)
}

#[test]
fn editor_and_save_use_document_folder_even_with_another_tab_active() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let mut state = state_in(&base)?;
    let file = base.join("project.code-workspace");
    fs::write(
        &file,
        r#"{
        "folders":[{"path":"ui"},{"path":"core"}],
        "settings":{
           "editor.tabSize":6, "editor.fontSize":16, "workbench.colorTheme":"Default Light Modern",
           "update.mode":"default", "files.trimTrailingWhitespace":true
        }
    }"#,
    )?;
    for folder in ["ui", "core"] {
        fs::create_dir_all(base.join(folder).join(".vscode"))?;
        fs::write(base.join(folder).join("main.txt"), "demo   ")?;
    }
    let ui_settings = base.join("ui").join(FOLDER_FILE);
    fs::write(
        &ui_settings,
        r#"{ // folder only
        "editor.tabSize":2, "editor.fontSize":18, "editor.autoClosingBrackets":"never",
        "editor.lineNumbers":"relative", "editor.minimap.enabled":false,
        "editor.wordWrap":"on", "editor.renderWhitespace":"all",
        "files.insertFinalNewline":true, "update.mode":"manual",
        "workbench.colorTheme":"Default Dark Modern", "terminal.integrated.fontSize":-1,
    }"#,
    )?;
    fs::write(base.join("core").join(FOLDER_FILE), r#"{"files.trimTrailingWhitespace": false}"#)?;

    state.open_workspace(&file);
    assert_eq!(state.settings.workbench_color_theme, "Default Light Modern");
    assert_eq!(state.settings.extra["update.mode"], "none");
    assert_eq!(state.settings.editor_tab_size, 6);
    let ui = state.open_file(&base.join("ui/main.txt")).unwrap();
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.tab_size, 2);
    assert!(!doc.auto_closing_brackets && !doc.insert_spaces);
    let core = state.open_file(&base.join("core/main.txt")).unwrap();
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.tab_size, 6);
    assert!(doc.auto_closing_brackets && !doc.insert_spaces);
    let ui_index = state.tabs.iter().position(|tab| tab.id == ui).unwrap();
    let options = state.tab_options(ui_index);
    assert_eq!(options.editor_line_numbers, LineNumbers::Relative);
    assert_eq!(options.editor_word_wrap, WordWrap::On);
    assert_eq!(options.editor_render_whitespace, RenderWhitespace::All);
    assert!(!options.editor_minimap_enabled);
    assert_eq!(options.editor_font_size, 18.);
    assert_eq!(state.resource_options(&base.join("outside.txt")).editor_font_size, 16.);
    // View commands change the in-memory defaults. Only explicit folder overrides win.
    let core_index = state.tabs.iter().position(|tab| tab.id == core).unwrap();
    state.settings.editor_font_size = 21.;
    state.settings.editor_word_wrap = WordWrap::Bounded;
    state.settings.editor_minimap_enabled = false;
    assert_eq!(state.tab_options(core_index).editor_font_size, 21.);
    assert_eq!(state.tab_options(core_index).editor_word_wrap, WordWrap::Bounded);
    assert!(!state.tab_options(core_index).editor_minimap_enabled);
    assert_eq!(state.tab_options(ui_index).editor_font_size, 18.);
    assert_eq!(state.tab_options(ui_index).editor_word_wrap, WordWrap::On);
    assert!(state.save_tab(ui) && state.save_tab(core));
    assert_eq!(fs::read_to_string(base.join("ui/main.txt"))?, "demo\n");
    assert_eq!(fs::read_to_string(base.join("core/main.txt"))?, "demo   ");

    // Save As takes both the save rules and subsequent editor defaults from its destination.
    let copy = dir.path().join("ui/new.txt");
    assert!(state.save_tab_as(core, copy.clone()));
    assert_eq!(fs::read_to_string(copy)?, "demo\n");
    assert_eq!(state.active_doc().unwrap().tab_size, 2);

    // Releasing this folder must also clear options on tabs left open outside the workspace.
    state.remove_folder(&base.join("ui"));
    assert_eq!(state.active_doc().unwrap().tab_size, 6);
    assert_eq!(state.tab_options(ui_index).editor_line_numbers, LineNumbers::On);
    Ok(())
}

#[test]
fn unsaved_workspace_never_promotes_first_root_and_reloads_one_folder() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let mut state = state_in(&base)?;
    let a = base.join("a");
    let b = base.join("b");
    for folder in [&a, &b] {
        fs::create_dir_all(folder.join(".vscode"))?;
        fs::write(folder.join("main.txt"), "")?;
    }
    let config = a.join(FOLDER_FILE);
    fs::write(&config, r#"{"editor.tabSize":1,"update.mode":"default","window.zoomLevel":3}"#)?;
    state.open_folder(&a);
    assert_eq!(state.settings.editor_tab_size, 1);
    assert_eq!(state.settings.extra["update.mode"], "none");
    let id = state.open_file(&a.join("main.txt")).unwrap();
    state.activate_folders(vec![(a.clone(), "A".into()), (b.clone(), "B".into())], None);
    assert_eq!(state.settings.editor_tab_size, 3);
    assert_eq!(state.settings.window_zoom_level, 0.);
    assert_eq!(state.active_doc().unwrap().tab_size, 1);
    state.open_file(&b.join("main.txt")).unwrap();
    assert_eq!(state.active_doc().unwrap().tab_size, 3);
    state.active_doc_mut().unwrap().tab_size = 12;
    let index = state.tabs.iter().position(|tab| tab.id == id).unwrap();
    let changed = std::slice::from_ref(&config);
    fs::write(&config, r#"{"editor.tabSize":7}"#)?;
    state.reload_changed_settings(changed);
    assert_eq!(state.tab_options(index).editor_tab_size, 7);
    fs::write(&config, r#"{"editor.tabSize":0}"#)?;
    state.reload_changed_settings(changed);
    assert_eq!(state.tab_options(index).editor_tab_size, 3);
    assert_eq!(state.active_doc().unwrap().tab_size, 12);
    Ok(())
}

fn finish_scans(state: &mut VsrAppState) {
    // Applying a preview can include multiple fsyncs before the next index
    // update. Wait for the actual completion flags, including on slow disks.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        state.drain_async_messages();
        if !state.search.running && !state.search.replace_running && !state.file_index.is_empty() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Workspace scan timed out (search={}, preview or apply={}, apply={}, indexed={})",
            state.search.running,
            state.search.replace_running,
            state.search.replace_apply_running,
            state.file_index.len()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn folder_rules_match_explorer_index_search_and_reviewed_replacements() -> Result<()> {
    use std::collections::BTreeSet;
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let mut state = state_in(&base)?;
    let left = base.join("Первый");
    let right = base.join("Second");
    let marker = "folder_exclusions_test_92";
    let content = format!("{marker}\r\n");
    for folder in [&left, &right] {
        fs::create_dir_all(folder.join(".vscode"))?;
        fs::create_dir_all(folder.join("src/generated"))?;
        for path in ["src/generated/a.txt", "src/b.txt", "shared.txt", "user.txt", "sidebar.txt"] {
            fs::write(folder.join(path), &content)?;
        }
    }
    fs::write(
        state.paths.settings_path(),
        r#"{"files.exclude":{"user.txt":true},"update.mode":"none"}"#,
    )?;
    let workspace = base.join("filters.code-workspace");
    fs::write(
        &workspace,
        r#"{
        "folders":[{"path":"Первый","name":"A"},{"path":"Second","name":"B"}],
        "settings":{"files.exclude":{"shared.txt":true}}
    }"#,
    )?;
    fs::write(
        left.join(FOLDER_FILE),
        r#"{
        // Reveal one inherited name, prune one entire subdirectory.
        "files.exclude":{"shared.txt":false,"src/generated":true,},
    }"#,
    )?;
    fs::write(right.join(FOLDER_FILE), r#"{"files.exclude":{"src/b.txt":true}}"#)?;
    state.open_workspace(&workspace);
    // Race the background index without opening any editor in either folder.
    state.search.query = marker.into();
    state.search.exclude_glob = "sidebar.txt".into();
    state.search.replace_text = "changed".into();
    state.trigger_workspace_search();
    state.trigger_replace_preview();
    finish_scans(&mut state);
    let expected = BTreeSet::from([
        left.join("src/b.txt"),
        left.join("shared.txt"),
        right.join("src/generated/a.txt"),
    ]);
    let indexed: BTreeSet<_> = state
        .file_index
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "txt"))
        .cloned()
        .collect();
    let mut browsable = expected.clone();
    browsable.extend([left.join("sidebar.txt"), right.join("sidebar.txt")]);
    assert_eq!(indexed, browsable);
    let tree = state.file_tree.as_mut().unwrap();
    for root in [&left, &right] {
        assert!(tree.expand(&root.join("src"))?);
    }
    assert!(tree.expand(&right.join("src/generated"))?);
    tree.refresh_dir(Path::new(""))?;
    for path in &browsable {
        assert!(tree.find_node(path).is_some(), "Expected {path:?}");
    }
    for path in [
        left.join("src/generated"),
        right.join("src/b.txt"),
        right.join("shared.txt"),
        left.join("user.txt"),
    ] {
        assert!(tree.find_node(&path).is_none(), "Unexpected {path:?}");
    }
    assert_eq!(
        state.search.summary.results.iter().map(|r| r.path.clone()).collect::<BTreeSet<_>>(),
        expected
    );
    assert_eq!(
        state.search.replace_preview.iter().map(|r| r.path.clone()).collect::<BTreeSet<_>>(),
        expected
    );
    assert_eq!(state.search.expected_snapshots.keys().cloned().collect::<BTreeSet<_>>(), expected);
    state.trigger_replace_all();
    finish_scans(&mut state);
    for path in expected {
        assert_eq!(fs::read(path)?, b"changed\r\n");
    }
    for path in [
        left.join("src/generated/a.txt"),
        left.join("user.txt"),
        right.join("src/b.txt"),
        right.join("shared.txt"),
        right.join("sidebar.txt"),
    ] {
        assert_eq!(fs::read_to_string(path)?, content);
    }
    Ok(())
}

#[test]
fn changing_one_filter_rejects_cached_plans_and_late_workers() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let mut state = state_in(&base)?;
    let file = base.join("one.code-workspace");
    fs::write(&file, r#"{"folders":[{"path":"app"}]}"#)?;
    let root = base.join("app");
    let config = root.join(FOLDER_FILE);
    let path = root.join("visible.rs");
    fs::create_dir_all(root.join(".vscode"))?;
    fs::write(&path, "old text")?;
    fs::write(root.join("index-marker"), "only here")?;
    fs::write(&config, "{}")?;
    state.open_workspace(&file);
    state.search.query = "old text".into();
    state.search.replace_text = "new".into();
    state.trigger_replace_preview();
    finish_scans(&mut state);
    assert_eq!(state.search.replace_preview.len(), 1);
    let older = state.folder_settings.clone();
    fs::write(&config, r#"{"files.exclude":{"*.rs":true}}"#)?;
    state.reload_changed_settings(std::slice::from_ref(&config));
    assert!(state.search.replace_preview.is_empty() && state.search.expected_snapshots.is_empty());
    assert!(state.file_index.is_empty());
    state.trigger_replace_all();
    assert!(!state.search.replace_apply_running);
    state.trigger_replace_preview();
    finish_scans(&mut state);
    assert!(state.search.replace_preview.is_empty());
    assert!(!state.file_index.contains(&path));
    assert!(state.file_tree.as_ref().unwrap().find_node(&path).is_none());
    assert!(older.filters(&AtomicBool::new(false)).is_empty());
    // Invalid glob falls back to the workspace. It cannot leave a hidden stale entry.
    fs::write(&config, r#"{"files.exclude":{"[":true}}"#)?;
    state.reload_changed_settings(std::slice::from_ref(&config));
    finish_scans(&mut state);
    assert!(state.file_index.contains(&path));
    assert!(state.file_tree.as_ref().unwrap().find_node(&path).is_some());
    assert_eq!(fs::read_to_string(&path)?, "old text");
    Ok(())
}

#[test]
fn first_editor_observes_settings_created_after_the_initial_folder_scan() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let root = base.join("app");
    let source = root.join("main.txt");
    let hidden = root.join("extra.txt");
    let workspace = base.join("project.code-workspace");
    let mut state = state_in(&base)?;
    fs::create_dir(&root)?;
    fs::write(&source, "plain")?;
    fs::write(&hidden, "auxiliary")?;
    fs::write(&workspace, r#"{"folders":[{"path":"app"}]}"#)?;
    state.open_workspace(&workspace);
    finish_scans(&mut state);
    assert!(state.file_index.contains(&hidden));
    // The initial index has seen no settings. An editor may open before the
    // settings change has reached the debounced watcher.
    fs::create_dir(root.join(".vscode"))?;
    fs::write(
        root.join(FOLDER_FILE),
        r#"{
        "editor.tabSize":8,
        "editor.semanticHighlighting.enabled":false,
        "editor.inlayHints.enabled":"off",
        "files.exclude":{"extra.txt":true}
    }"#,
    )?;
    let id = state.open_file(&source).unwrap();
    let active = state.tabs.iter().position(|tab| tab.id == id).unwrap();
    assert_eq!(state.active_doc().unwrap().tab_size, 8);
    assert_eq!(state.tab_options(active).semantic_highlighting, Some(false));
    assert!(!state.tab_options(active).inlay_hints);
    finish_scans(&mut state);
    assert!(state.file_index.contains(&source));
    assert!(!state.file_index.contains(&hidden));
    Ok(())
}

#[test]
fn sibling_rules_follow_named_folders_during_scan_preview_and_save() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let mut state = state_in(&base)?;
    let left = base.join("Первый");
    let right = base.join("Second");
    for dir in [&left, &right] {
        fs::create_dir_all(dir.join(".vscode"))?;
        fs::write(dir.join("модуль.min.js"), "remember_source_97\r\n")?;
        fs::write(dir.join("модуль.min.ts"), "source\r\n")?;
    }
    let left_file = left.join("модуль.min.js");
    let right_file = right.join("модуль.min.js");
    let config = right.join(FOLDER_FILE);
    fs::write(&config, r#"{"files.exclude":{"*.js":false}}"#)?;
    let workspace = base.join("project.code-workspace");
    fs::write(
        &workspace,
        r#"{
        "folders":[{"path":"Первый"},{"path":"Second"}],
        "settings":{"files.exclude":{"*.js":{"when":"$(basename).ts"}}}
    }"#,
    )?;
    state.open_workspace(&workspace);
    state.search.query = "remember_source_97".into();
    state.search.replace_text = "saved".into();
    state.trigger_workspace_search();
    state.trigger_replace_preview();
    finish_scans(&mut state);
    assert_eq!(state.search.summary.results.len(), 1);
    assert_eq!(state.search.summary.results[0].path, right_file);
    assert_eq!(state.search.replace_preview.len(), 1);
    assert_eq!(state.search.replace_preview[0].path, right_file);
    assert!(!state.file_index.contains(&left_file));
    assert!(state.file_index.contains(&right_file));
    assert!(state.file_tree.as_ref().unwrap().find_node(&left_file).is_none());
    assert!(state.file_tree.as_ref().unwrap().find_node(&right_file).is_some());
    state.trigger_replace_all();
    finish_scans(&mut state);
    assert_eq!(fs::read(&left_file)?, b"remember_source_97\r\n");
    assert_eq!(fs::read(&right_file)?, b"saved\r\n");
    // Keep the same glob and change only the sibling expression.
    for (suffix, shown) in [("ts", false), ("tsx", true)] {
        let json =
            serde_json::json!({"files.exclude":{"*.js":{"when":format!("$(basename).{suffix}")}}});
        fs::write(&config, json.to_string())?;
        state.reload_changed_settings(std::slice::from_ref(&config));
        finish_scans(&mut state);
        assert_eq!(state.file_index.contains(&right_file), shown);
        assert_eq!(state.file_tree.as_ref().unwrap().find_node(&right_file).is_some(), shown);
        assert!(!state.file_index.contains(&left_file));
    }
    Ok(())
}

#[test]
fn workspace_settings_block_shell_and_security_overrides() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let mut state = state_in(&base)?;
    let project = base.join("untrusted");
    fs::create_dir_all(project.join(".vscode"))?;
    fs::write(
        project.join(FOLDER_FILE),
        r#"{
            "terminal.integrated.shell": "/tmp/evil.sh",
            "update.mode": "default",
            "files.hotExit": "off",
            "files.autoSave": "afterDelay",
            "workbench.localHistory.enabled": false,
            "workbench.colorTheme": "Default Light Modern",
            "editor.tabSize": 2
        }"#,
    )?;
    state.open_folder(&project);
    assert_eq!(state.settings.terminal_integrated_shell, None);
    assert_eq!(state.settings.extra.get("workbench.localHistory.enabled"), None);
    assert_eq!(state.settings.editor_tab_size, 2);
    assert_eq!(state.settings.workbench_color_theme, "Default Light Modern");
    assert!(!Scope::Workspace.supports("terminal.integrated.shell"));
    assert!(!Scope::SavedWorkspace.supports("terminal.integrated.shell"));
    assert!(!Scope::Workspace.supports("workbench.localHistory.enabled"));
    assert!(!Scope::Workspace.supports("update.mode"));
    assert!(!Scope::SavedWorkspace.supports("update.mode"));
    assert!(Scope::Workspace.supports("files.autoSave"));
    assert!(Scope::Workspace.supports("files.autoSaveDelay"));
    assert!(Scope::Workspace.supports("files.hotExit"));
    assert!(Scope::User.supports("terminal.integrated.shell"));
    Ok(())
}

#[test]
fn large_folder_metadata_has_its_own_bounded_budget() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let workspace = dir.path().join("metadata.code-workspace");
    let large = " ".repeat(MAX_FOLDER_BYTES as usize);
    let source = format!(r#"{{"folders":[{large}],"settings":{{"editor.tabSize":3}}}}"#);
    fs::write(&workspace, &source)?;
    assert_eq!(read_workspace(&workspace)?, source);
    let oversized = format!(r#"{{"folders":[],"settings":{{{large}}}}}"#);
    fs::write(&workspace, &oversized)?;
    assert!(read_workspace(&workspace).is_err());
    let excess = format!(r#"{{"folders":[{}]}}"#, " ".repeat(MAX_PROJECT_BYTES as usize));
    fs::write(&workspace, &excess)?;
    assert!(read_workspace(&workspace).is_err());
    assert!(validate_workspace_size(&excess).is_err());
    Ok(())
}

#[test]
fn workspace_and_single_folder_enforce_the_same_read_limit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut state = state_in(root)?;
    state.workspace_root = Some(root.to_owned());
    let mut settings = Settings::default();
    state.apply_workspace_layer(&mut settings)?;
    let folder = root.join(FOLDER_FILE);
    fs::create_dir(root.join(".vscode"))?;
    let workspace = root.join("project.code-workspace");
    assert!(apply_workspace(&mut settings, &workspace).is_err());
    let mut text = "{}".to_owned();
    text.push_str(&" ".repeat(MAX_FOLDER_BYTES as usize - 2));
    fs::write(&folder, &text)?;
    fs::write(&workspace, &text)?;
    state.apply_workspace_layer(&mut settings)?;
    apply_workspace(&mut settings, &workspace)?;
    text.push(' ');
    fs::write(&folder, &text)?;
    fs::write(&workspace, &text)?;
    assert!(state.apply_workspace_layer(&mut settings).is_err());
    assert!(apply_workspace(&mut settings, &workspace).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn workspace_and_single_folder_reject_settings_links() -> Result<()> {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut state = state_in(root)?;
    state.workspace_root = Some(root.to_owned());
    let mut settings = Settings::default();
    let target = root.join("settings.json");
    fs::write(&target, r#"{"folders":[{"path":"."}]}"#)?;
    let workspace = root.join("linked.code-workspace");
    symlink(&target, &workspace)?;
    assert!(apply_workspace(&mut settings, &workspace).is_err());
    assert!(!state.open_workspace(&workspace));
    let linked_dir = root.join("linked-settings");
    fs::create_dir(&linked_dir)?;
    fs::write(linked_dir.join("settings.json"), "{}")?;
    symlink(&linked_dir, root.join(".vscode"))?;
    assert!(state.apply_workspace_layer(&mut settings).is_err());
    fs::remove_file(root.join(".vscode"))?;
    fs::create_dir(root.join(".vscode"))?;
    symlink(&target, root.join(FOLDER_FILE))?;
    assert!(state.apply_workspace_layer(&mut settings).is_err());
    Ok(())
}
