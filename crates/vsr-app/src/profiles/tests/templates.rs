use super::*;
use std::fs;
use vsr_config::{ContextKeys, KeyEventSpec, Modifiers as Keys};
use vsr_workspace::EditorWrite;

mod duplicate;

const ALL: Parts = Parts { editor: true, appearance: true, shortcuts: true };

fn base(dir: &Path) -> Result<AppPaths> {
    let paths = AppPaths::from_root_dirs(dir.join("config"), dir.join("data"), dir.join("cache"));
    paths.ensure_dirs()?;
    Ok(paths)
}

fn request(name: &str, parts: Parts) -> Request {
    Request { name: name.into(), create: true, workspace: None, parts, duplicate: None }
}

#[test]
fn copied_user_preferences_and_shortcuts_work_in_an_independent_window() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = base(temp.path())?.create_profile("Работа")?;
    let original = r##"{
        // private information
        "editor.tabSize": 2, "editor.fontSize": 17.5, "editor.wordWrap": "on",
        "editor.inlayHints.enabled": "off", "editor.parameterHints.enabled": false,
        "editor.semanticHighlighting.enabled": true,
        "workbench.colorTheme": "Default Dark+", "window.zoomLevel": 1.5,
        "workbench.iconTheme": "vsrustium-minimal",
        "workbench.tree.enableStickyScroll": false, "terminal.integrated.shell": "/private/bin",
        "editor.fontFamily": "private", "files.hotExit": "off", "files.autoSave": "afterDelay",
        "update.mode": "none", "editor.formatOnSave": true, "extension.token": "private",
        "workbench.colorCustomizations": {"private": "#123456"}, "[rust]": {"editor.tabSize": 5},
    }"##;
    let keys = r#"[
        // private keybindings
        {"key":"ctrl+p","command":"-workbench.action.quickOpen"},
        {"key":"ctrl+k ctrl+q","command":"workbench.action.quickOpen","when":"editorTextFocus && editorLangId == 'rust'"},
        {"key":"ctrl+q","command":"-workbench.action.quit"},
        {"key":"ctrl+g","command":"private.extension"},
        {"key":"ctrl+h","command":"actions.find","args":"private"},
        {"key":"ctrl+u","command":"undo","when":"resourcePath == '/private'"},
        {"key":"ctrl+y","command":"undo","when":"editorLangId == 'private'"},
        {"key":"ctrl+private","command":"undo"},
    ]"#;
    fs::write(paths.settings_path(), original)?;
    fs::write(paths.keybindings_path(), keys)?;
    fs::write(paths.snippets_dir().join("x.json"), "private")?;
    fs::write(paths.extensions_dir().join("manifest"), "private")?;
    fs::write(paths.recent_workspaces_path(), "private")?;
    fs::write(paths.data_dir.join("grants.json"), "private")?;
    fs::write(paths.cache_dir.join("history"), "private")?;
    let copy = request("Учёба & 中文", ALL);
    let review = Review::load(&paths, copy.clone())?;
    assert!(copy.prepare(&paths, None).is_err());
    let dest = copy.prepare(&paths, Some(&review))?;
    assert_eq!(dest.profile_name(), copy.name);
    let text = fs::read_to_string(dest.settings_path())?;
    let settings = vsr_config::parse_jsonc_value(&text)?;
    assert_eq!(settings.as_object().unwrap().len(), 20);
    assert_eq!(settings["editor.inlayHints.enabled"], "off");
    assert_eq!(settings["editor.parameterHints.enabled"], false);
    assert_eq!(settings["editor.semanticHighlighting.enabled"], true);
    assert_eq!(settings["editor.tabSize"], 2);
    assert_eq!(settings["editor.wordWrap"], "on");
    assert_eq!(settings["window.zoomLevel"], 1.5);
    assert_eq!(settings["workbench.tree.enableStickyScroll"], false);
    assert!(!text.contains("private"));
    assert_eq!(fs::read_dir(dest.extensions_dir())?.count(), 0);
    assert_eq!(fs::read_dir(dest.snippets_dir())?.count(), 0);
    assert_eq!(fs::read_dir(&dest.cache_dir)?.count(), 0);
    assert_eq!(fs::read_dir(&dest.data_dir)?.count(), 1);
    let rules = fs::read_to_string(dest.keybindings_path())?;
    assert!(!rules.contains("private"));
    assert_eq!(vsr_config::parse_jsonc_value(&rules)?.as_array().unwrap().len(), 3);
    let state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), dest.clone())?;
    assert_eq!(state.settings.workbench_color_theme, "Default Dark+");
    assert_eq!(state.palette.file_icons, crate::theme::FileIconTheme::Minimal);
    assert_eq!(state.settings.editor_font_size, 17.5);
    let options = crate::folder_settings::Options::resolve(&state.settings, None);
    assert!(!options.inlay_hints);
    assert_eq!(options.semantic_highlighting, Some(true));
    assert_eq!(state.settings.extra["editor.parameterHints.enabled"], false);
    assert!(state.settings.terminal_integrated_shell.is_none());
    let ctrl = |s: &str| KeyEventSpec::new(Keys { ctrl: true, ..Keys::default() }, s);
    let chord = [ctrl("k"), ctrl("q")];
    let context =
        ContextKeys::new().with_bool("editorTextFocus", true).with_str("editorLangId", "rust");
    assert!(state.keybindings.match_chords(&[ctrl("p")]).is_none());
    assert!(state.keybindings.match_chords_with_context(&chord, &ContextKeys::new()).is_none());
    assert_eq!(
        state.keybindings.match_chords_with_context(&chord, &context).unwrap().as_str(),
        "workbench.action.quickOpen"
    );
    assert!(state
        .keybindings
        .fallback_removed(&vsr_config::KeyChord::parse("ctrl+q")?, "workbench.action.quit"));
    assert_eq!(fs::read_to_string(paths.settings_path())?, original);
    assert_eq!(fs::read_to_string(paths.keybindings_path())?, keys);
    assert_eq!(paths.open_profile(&copy.name)?, dest);
    Ok(())
}

#[test]
fn categories_only_read_selected_files_and_custom_themes_stay_private() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path())?;
    fs::write(
        paths.settings_path(),
        r#"{"editor.tabSize":7,"workbench.colorTheme":"private","workbench.iconTheme":"private","window.zoomLevel":2}"#,
    )?;
    fs::write(paths.keybindings_path(), "invalid")?;
    for (name, parts, count) in [
        ("editor", Parts { editor: true, ..Parts::default() }, 16),
        ("appearance", Parts { appearance: true, ..Parts::default() }, 2),
    ] {
        let req = request(name, parts);
        let review = Review::load(&paths, req.clone())?;
        let dest = req.prepare(&paths, Some(&review))?;
        let saved = vsr_config::parse_jsonc_value(&fs::read_to_string(dest.settings_path())?)?;
        assert_eq!(saved.as_object().unwrap().len(), count);
        assert_eq!(saved.get("editor.tabSize").is_some(), parts.editor);
        if parts.editor {
            assert_eq!(saved["editor.inlayHints.enabled"], "on");
            assert_eq!(saved["editor.parameterHints.enabled"], true);
            assert_eq!(saved["editor.semanticHighlighting.enabled"], "configuredByTheme");
        }
        assert_eq!(saved.get("window.zoomLevel").is_some(), parts.appearance);
        assert!(saved.get("workbench.colorTheme").is_none());
        assert!(saved.get("workbench.iconTheme").is_none());
        assert!(!dest.keybindings_path().exists());
    }
    fs::write(paths.settings_path(), "invalid")?;
    let empty = request("Empty", Parts::default()).prepare(&paths, None)?;
    assert!(!empty.settings_path().exists() && !empty.keybindings_path().exists());
    fs::write(paths.keybindings_path(), r#"[{"key":"ctrl+alt+u","command":"undo"}]"#)?;
    let req = request("keys", Parts { shortcuts: true, ..Parts::default() });
    let review = Review::load(&paths, req.clone())?;
    let dest = req.prepare(&paths, Some(&review))?;
    assert!(!dest.settings_path().exists() && dest.keybindings_path().is_file());
    Ok(())
}

#[test]
fn invalid_duplicate_oversized_and_linked_sources_are_rejected_before_creation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path())?;
    let req = request("New", ALL);
    for settings in [
        r#"{"editor.tabSize":77}"#,
        r#"{"editor.tabSize":null}"#,
        r#"{"editor.tabSize":1,"editor.\u0074abSize":2}"#,
        r#"{"editor.inlayHints.enabled":false,"editor.inlayHints.\u0065nabled":"on"}"#,
        r#"{"editor.parameterHints.enabled":"true"}"#,
        r#"{"editor.semanticHighlighting.enabled":"false"}"#,
        r#"{"workbench.tree.enableStickyScroll":false,"workbench.tree.enableStickyScroll":true}"#,
        "[]",
        "{} /* broken",
    ] {
        fs::write(paths.settings_path(), settings)?;
        assert!(Review::load(&paths, req.clone()).is_err(), "{settings}");
    }
    fs::write(paths.settings_path(), "{}")?;
    for keys in [
        r#"[{"key":"f1","command":"undo","comm\u0061nd":"redo"}]"#,
        r#"[{"key":"ctrl+","command":"undo"}]"#,
        r#"[{"key":"ctrl+p"}]"#,
        "{}",
        "[] /* broken",
    ] {
        fs::write(paths.keybindings_path(), keys)?;
        assert!(Review::load(&paths, req.clone()).is_err(), "{keys}");
    }
    for bytes in [vec![0xff], vec![b' '; 1024 * 1024 + 1]] {
        fs::write(paths.keybindings_path(), bytes)?;
        assert!(Review::load(&paths, req.clone()).is_err());
    }
    fs::remove_file(paths.keybindings_path())?;
    #[cfg(unix)]
    {
        let outside = dir.path().join("outside");
        fs::write(&outside, "[]")?;
        std::os::unix::fs::symlink(&outside, paths.keybindings_path())?;
        assert!(Review::load(&paths, req.clone()).is_err());
        fs::remove_file(paths.keybindings_path())?;
        fs::hard_link(&outside, paths.keybindings_path())?;
        assert!(Review::load(&paths, req.clone()).is_err());
        fs::remove_file(paths.keybindings_path())?;
        assert_eq!(fs::read_to_string(outside)?, "[]");
    }
    fs::create_dir(paths.keybindings_path())?;
    assert!(Review::load(&paths, req).is_err());
    assert_eq!(paths.profile_names()?, ["Default"]);
    Ok(())
}

#[test]
fn review_pins_paths_selection_file_existence_and_even_comment_only_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path())?;
    let req = request("Destination", ALL);
    let other = paths.create_profile("Other")?;
    fs::write(paths.settings_path(), "{}")?;
    let review = Review::load(&paths, req.clone())?;
    assert!(req.prepare(&other, Some(&review)).is_err());
    assert!(request("Changed", ALL).prepare(&paths, Some(&review)).is_err());
    assert!(request("Destination", Parts::default()).prepare(&paths, Some(&review)).is_err());
    for path in [paths.settings_path(), paths.keybindings_path()] {
        let _lock = EditorWrite::try_begin(&path)?;
        assert!(req.prepare(&paths, Some(&review)).is_err());
    }
    fs::write(paths.keybindings_path(), "[]")?;
    assert!(req.prepare(&paths, Some(&review)).is_err());
    let review = Review::load(&paths, req.clone())?;
    fs::write(paths.settings_path(), "{} // changed")?;
    assert!(req.prepare(&paths, Some(&review)).is_err());
    let review = Review::load(&paths, req.clone())?;
    fs::remove_file(paths.keybindings_path())?;
    assert!(req.prepare(&paths, Some(&review)).is_err());
    assert_eq!(paths.profile_names()?, ["Default", "Other"]);
    let review = Review::load(&paths, req.clone())?;
    let winner = paths.create_profile(&req.name)?;
    fs::write(winner.settings_path(), "preserve")?;
    assert!(req.prepare(&paths, Some(&review)).is_err());
    assert_eq!(fs::read_to_string(winner.settings_path())?, "preserve");
    Ok(())
}

#[test]
fn hidden_user_drafts_and_dirty_shortcut_tabs_block_confirmation() -> Result<()> {
    use crate::ui::settings_view::drafts;
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path())?;
    fs::write(paths.keybindings_path(), "[]")?;
    let ctx = Context::default();
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths.clone())?;
    let req = request("New", ALL);
    let review = Review::load(&paths, req.clone())?;
    drafts::edit(&state, &ctx, &paths.settings_path(), r#"{"editor.tabSize":3}"#);
    assert!(review.check_drafts(&state, &ctx).is_err());
    drafts::discard(&state, &ctx);
    review.check_drafts(&state, &ctx)?;
    state.open_file(&paths.keybindings_path()).unwrap();
    state.active_doc_mut().unwrap().insert_text("// draft\n");
    let mut dialog = picker();
    dialog.draft.clone_from(&req.name);
    dialog.parts = ALL;
    dialog.review = Some(Arc::new(review));
    dialog.start(&state, &ctx, Action::Open(req));
    assert!(dialog.error.is_some() && dialog.worker.is_none() && dialog.review.is_none());
    assert_eq!(paths.profile_names()?, ["Default"]);
    Ok(())
}

#[test]
fn review_distinguishes_selected_and_skipped_shortcuts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let paths = base(temp.path())?;
    fs::write(
        paths.keybindings_path(),
        r#"[{"key":"ctrl+alt+o","command":"workbench.action.quickOpen"},
            {"key":"ctrl+alt+w","command":"external.not.installed"}]"#,
    )?;
    let parts = Parts { shortcuts: true, ..Default::default() };
    let review = Review::load(&paths, request("Teal Desk", parts))?;
    let out = Context::default().run(RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            review.draw(ui, true, &mut BTreeSet::new());
        });
    });
    let labels: Vec<_> = out
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect();
    assert!(labels.iter().any(|text| text.ends_with("0 settings  ·  1 shortcut rule")));
    assert!(labels.iter().any(|text| text.starts_with("Skipped 1 rule with ")));
    Ok(())
}

#[test]
fn narrow_picker_previews_before_creating_and_supports_back_and_cancel() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path())?;
    let state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths.clone())?;
    let ctx = Context::default();
    let mut dialog = picker();
    dialog.draft = "Development".to_owned();
    // 640 × 420 at 125% UI scale.
    let click =
        |dialog: &mut Dialog, label| click_at_size(&ctx, dialog, label, egui::vec2(512., 336.));
    for label in ["Editor", "Appearance", "Keyboard Shortcuts"] {
        assert!(matches!(click(&mut dialog, label), Action::None));
    }
    assert_eq!(dialog.parts, ALL);
    let Action::Review(req) = click(&mut dialog, "Review Profile…") else {
        panic!("copy selections must require a review");
    };
    dialog.review = Some(Arc::new(Review::load(&paths, req.clone())?));
    let back = click(&mut dialog, "Back");
    assert!(matches!(back, Action::Back));
    dialog.start(&state, &ctx, back);
    assert!(dialog.review.is_none() && dialog.worker.is_none());
    assert_eq!(dialog.parts, ALL);
    assert!(matches!(click(&mut dialog, "Review Profile…"), Action::Review(_)));
    dialog.review = Some(Arc::new(Review::load(&paths, req.clone())?));
    assert!(matches!(click(&mut dialog, "Cancel"), Action::Cancel));
    assert_eq!(paths.profile_names()?, ["Default"]);
    let Action::Open(confirmed) = click(&mut dialog, "Create and Open in New Window") else {
        panic!("explicit confirmation required");
    };
    assert_eq!(req, confirmed);
    assert_eq!(paths.profile_names()?, ["Default"]);
    Ok(())
}

#[test]
fn profile_publisher_never_replaces_existing_directories_or_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let stage = dir.path().join("stage");
    let target = dir.path().join("target");
    fs::create_dir(&stage)?;
    fs::write(stage.join("settings.json"), "new")?;
    fs::create_dir(&target)?;
    assert!(vsr_workspace::lock::publish_directory(&stage, &target).is_err());
    assert_eq!(fs::read_dir(&target)?.count(), 0);
    fs::remove_dir(&target)?;
    fs::write(&target, "keep")?;
    assert!(vsr_workspace::lock::publish_directory(&stage, &target).is_err());
    assert_eq!(fs::read_to_string(&target)?, "keep");
    assert_eq!(fs::read_to_string(stage.join("settings.json"))?, "new");
    Ok(())
}

#[test]
fn simultaneous_creators_publish_one_complete_configuration() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = dir.path().join("local");
    let paths = AppPaths::from_root_dirs(dir.path().join("roaming"), local.clone(), local);
    let barrier = std::sync::Barrier::new(2);
    let first = paths.create_profile("First")?;
    let second = paths.create_profile("Second")?;
    let req = request("Shared", ALL);
    let prepare = |source: &AppPaths, tab: usize, cmd: &str| -> Result<Review> {
        fs::write(source.settings_path(), format!(r#"{{"editor.tabSize":{tab}}}"#))?;
        fs::write(source.keybindings_path(), format!(r#"[{{"key":"ctrl+u","command":"{cmd}"}}]"#))?;
        Review::load(source, req.clone())
    };
    let left = prepare(&first, 2, "undo")?;
    let right = prepare(&second, 8, "redo")?;
    let results = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            barrier.wait();
            req.prepare(&first, Some(&left))
        });
        let b = scope.spawn(|| {
            barrier.wait();
            req.prepare(&second, Some(&right))
        });
        [a.join().unwrap(), b.join().unwrap()]
    });
    let [a, b] = results;
    assert_ne!(a.is_ok(), b.is_ok());
    let expected = if a.is_ok() { (2, "undo") } else { (8, "redo") };
    let dest = paths.open_profile("Shared")?;
    let settings = vsr_config::Settings::load_from_file(&dest.settings_path())?;
    let bindings: Vec<vsr_config::Keybinding> =
        vsr_config::parse_jsonc(&fs::read_to_string(dest.keybindings_path())?)?;
    assert_eq!((settings.editor_tab_size, bindings[0].command.as_str()), expected);
    Ok(())
}
