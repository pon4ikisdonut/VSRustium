use super::*;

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
