use super::super::{tests::click, Page, Scopes};
use super::*;
use serde_json::json;
use std::{fs, path::Path};
use vsr_core::AppPaths;

fn base(root: &Path) -> AppPaths {
    AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"))
}

fn profile(paths: AppPaths) -> Result<(VsrAppState, Document)> {
    let state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let scopes = Scopes::for_state(&state);
    let doc = scopes.open(&scopes.user);
    assert!(doc.error.is_none(), "{:?}", doc.error);
    Ok((state, doc))
}

fn shared(root: &Path) -> PathBuf {
    root.join("Мой файл.vsrustium-settings.json")
}

fn sample() -> Vec<u8> {
    serde_json::to_vec_pretty(&json!({"format": FORMAT, "settings": {"editor.tabSize": 2}}))
        .unwrap()
}

#[test]
fn profile_to_file_to_other_profile_is_selective_and_keeps_jsonc() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let personal = base(root);
    personal.ensure_dirs()?;
    let work = personal.create_profile("Команда")?;
    let sync = shared(root);
    let original = r#"{
        "editor.tabSize": 2, "editor.fontSize": 17.5, "editor.wordWrap": "on",
        "editor.fontFamily": "private", "workbench.colorTheme": "private",
        "terminal.integrated.shell": "/private", "files.hotExit": "off",
        "editor.formatOnSave": true, "update.mode": "manual",
        "[rust]": {"editor.tabSize": 7}, "externalExtension.token": "private"
    }"#;
    fs::write(personal.settings_path(), original)?;
    let workspace = root.join("test.code-workspace");
    let workspace_source = r#"{"folders":[],"settings":{"editor.tabSize":8}}"#;
    fs::write(&workspace, workspace_source)?;
    let (mut first, mut user) = profile(personal.clone())?;
    first.workspace_file = Some(workspace.clone());
    first.reload_workspace_settings();
    assert_eq!(first.settings.editor_tab_size, 8);
    let export = Review::open(&first, &user, sync.clone(), true)?;
    assert!(!sync.exists());
    export.apply(&first, &mut user)?;
    assert_eq!(fs::read_to_string(personal.settings_path())?, original);
    let bytes = fs::read(&sync)?;
    let values = decode(&bytes)?;
    // No new modes were set, so a default export still fits the original v1 reader.
    assert_eq!(values.len(), 13);
    assert!(!values.contains_key(INLAY_HINTS));
    assert!(!values.contains_key(SEMANTIC));
    assert!(!values.contains_key(PARAMETER_HINTS));
    assert_eq!(values["editor.tabSize"], 2);
    assert_eq!(values["editor.wordWrap"], "on");
    assert!(!String::from_utf8(bytes.clone())?.contains("private"));
    assert_eq!(fs::read_to_string(workspace)?, workspace_source);

    let text = "\u{feff}{\r\n    // keep\r\n    \"editor.tabSize\": 6,\r\n    \"[rust]\": {\"editor.tabSize\": 1},\r\n    \"custom\": \"private\",\r\n}\r\n";
    fs::write(work.settings_path(), text)?;
    let (second, mut other) = profile(work.clone())?;
    let mut import = Review::open(&second, &other, sync.clone(), false)?;
    assert!(import.selected.is_empty());
    assert!(import.apply(&second, &mut other).is_err());
    import.selected.extend(["editor.tabSize", "editor.wordWrap"]);
    import.apply(&second, &mut other)?;
    let expected = text.replacen(": 6,", ": 2,", 1).replacen(
        "{\r\n",
        "{\r\n    \"editor.wordWrap\": \"on\",\r\n",
        1,
    );
    assert_eq!(fs::read_to_string(work.settings_path())?, expected);
    assert_eq!(other.source, expected);
    assert_eq!(other.draft, expected);
    assert_eq!(other.values["editor.fontSize"], 14.0);
    assert_eq!(fs::read(&sync)?, bytes);
    let mut update = Review::open(&second, &other, sync.clone(), false)?;
    update.direction = Direction::Export;
    update.selected.insert("editor.fontSize");
    update.apply(&second, &mut other)?;
    let mut expected_values = values;
    expected_values["editor.fontSize"] = json!(14.0);
    assert_eq!(decode(&fs::read(&sync)?)?, expected_values);
    assert_eq!(fs::read_to_string(work.settings_path())?, expected);
    Ok(())
}

#[test]
fn schema_rejects_unknown_null_duplicate_unsafe_and_out_of_range_values() {
    for raw in [
        r#""editor.tabSize":0"#,
        r#""editor.tabSize":"2""#,
        r#""editor.fontSize":73"#,
        r#""editor.minimap.scale":4"#,
        r#""editor.wordWrap":"run""#,
        r#""editor.lineNumbers":{"on":null}"#,
        r#""editor.tabSize":null"#,
        r#""editor.insertSpaces":1"#,
        r#""editor.tabSize":2,"editor.tabSize":3"#,
        r#""editor.tabSize":2,"editor.\u0074abSize":3"#,
        r#""editor.inlayHints.enabled":"off","editor.inlayHints.\u0065nabled":true"#,
        r#""editor.semanticHighlighting.enabled":false,"editor.semanticHighlighting.enabled":true"#,
        r#""editor.parameterHints.enabled":"true""#,
        r#""editor.inlayHints.enabled":"offUnlessPressed""#,
        r#""editor.inlayHints.enabled":0"#,
        r#""editor.semanticHighlighting.enabled":"true""#,
        r#""editor.semanticHighlighting.enabled":null"#,
        r#""editor.parameterHints.enabled":{"command":"run"}"#,
        r#""editor.guides.indentation":true"#,
        r#""editor.renderControlCharacters":true"#,
        r#""editor.semanticHighlighting.enabled":true,"editor.unknown":false"#,
        r#""editor.semanticHighlighting.enabled":true,"emmet.triggerExpansionOnTab":true"#,
        r#""terminal.integrated.shell":"sh""#,
        r#""editor.fontFamily":"hidden""#,
        r#""editor.formatOnSave":true"#,
        r#""editor.tabSize":2,"unknown":null"#,
        r#""files.autoSave":"afterDelay""#,
        r#""editor.tabSize":2,"update.mode":"none""#,
        "",
    ] {
        let payload = format!(r#"{{"format":"{FORMAT}","settings":{{{raw}}}}}"#);
        assert!(decode(payload.as_bytes()).is_err(), "accepted {payload}");
    }
    for payload in [
        r#"{"format":"wrong","settings":{"editor.tabSize":2}}"#,
        r#"{"format":"vsrustium.editor-settings.v1","settings":{"editor.tabSize":2},"extra":false}"#,
        r#"{"format":"vsrustium.editor-settings.v1","settings":{},"settings":{"editor.tabSize":2}}"#,
        r#"{"editor.tabSize":2}"#,
        r#"["vsrustium.editor-settings.v1",{"editor.tabSize":2}]"#,
    ] {
        assert!(decode(payload.as_bytes()).is_err(), "accepted {payload}");
    }
}

#[test]
fn visual_modes_follow_user_values_and_preserve_unselected_aliases() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let personal = base(dir.path());
    personal.ensure_dirs()?;
    let work = personal.create_profile("Работа")?;
    let path = shared(dir.path());
    let original = r#"{
        "editor.inlayHints.enabled":false, "editor.parameterHints.enabled":false,
        "editor.semanticHighlighting.enabled":true,
        "[rust]":{"editor.inlayHints.enabled":"on"}, "terminal.integrated.shell":"private"
    }"#;
    fs::write(personal.settings_path(), original)?;
    let (mut first, mut user) = profile(personal.clone())?;
    first.settings.extra.insert(INLAY_HINTS.into(), "on".into());
    let mut export = Review::open(&first, &user, path.clone(), true)?;
    assert_eq!(export.selected.len(), KEYS.len());
    export.selected = [INLAY_HINTS, PARAMETER_HINTS, SEMANTIC].into_iter().collect();
    export.apply(&first, &mut user)?;
    let bytes = fs::read(&path)?;
    let parsed = decode(&bytes)?;
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed[INLAY_HINTS], false);
    assert_eq!(parsed[PARAMETER_HINTS], false);
    assert_eq!(parsed[SEMANTIC], true);
    assert_eq!(fs::read_to_string(personal.settings_path())?, original);

    let source = "{\r\n    // λ\r\n    \"editor.inlayHints.enabled\":\"off\",\r\n}\r\n";
    fs::write(work.settings_path(), source)?;
    let (mut second, mut other) = profile(work.clone())?;
    let mut import = Review::open(&second, &other, path.clone(), false)?;
    assert!(import.selected.is_empty() && !import.differs(INLAY_HINTS));
    assert!(import.differs(SEMANTIC) && import.differs(PARAMETER_HINTS));
    assert_eq!(import.local[SEMANTIC], "configuredByTheme");
    import.selected.insert(SEMANTIC);
    import.apply(&second, &mut other)?;
    assert_eq!(
        other.source,
        source.replacen("{\r\n", "{\r\n    \"editor.semanticHighlighting.enabled\": true,\r\n", 1)
    );
    assert_eq!(fs::read_to_string(work.settings_path())?, other.source);
    second.reload_workspace_settings();
    let options = crate::folder_settings::Options::resolve(&second.settings, None);
    assert!(!options.inlay_hints);
    assert_eq!(options.semantic_highlighting, Some(true));
    assert!(!second.settings.extra.contains_key(PARAMETER_HINTS));
    let mut update = Review::open(&second, &other, path.clone(), false)?;
    update.direction = Direction::Export;
    update.selected.insert(PARAMETER_HINTS);
    update.apply(&second, &mut other)?;
    let values = decode(&fs::read(path)?)?;
    assert_eq!(values[INLAY_HINTS], false);
    assert_eq!(values[PARAMETER_HINTS], true);
    Ok(())
}

#[test]
fn visual_preferences_reject_duplicate_and_untyped_user_values() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path());
    paths.ensure_dirs()?;
    let sync = shared(dir.path());
    for source in [
        r#"{"editor.inlayHints.enabled":"off","editor.inlayHints.\u0065nabled":true}"#,
        r#"{"editor.semanticHighlighting.enabled":"private"}"#,
        r#"{"editor.parameterHints.enabled":null}"#,
    ] {
        fs::write(paths.settings_path(), source)?;
        let (state, doc) = profile(paths.clone())?;
        assert!(Review::open(&state, &doc, sync.clone(), true).is_err());
        assert!(!sync.exists());
        assert_eq!(fs::read_to_string(paths.settings_path())?, source);
    }
    Ok(())
}

#[test]
fn duplicate_local_keys_block_both_copy_directions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path());
    paths.ensure_dirs()?;
    let source = r#"{ "editor.tabSize": 3, /* duplicate */ "editor.\u0074abSize": 8, }"#;
    fs::write(paths.settings_path(), source)?;
    let (state, doc) = profile(paths.clone())?;
    let sync = shared(dir.path());
    assert!(Review::open(&state, &doc, sync.clone(), true).is_err());
    assert!(!sync.exists());
    fs::write(&sync, sample())?;
    assert!(Review::open(&state, &doc, sync.clone(), false).is_err());
    assert_eq!(fs::read_to_string(paths.settings_path())?, source);
    assert_eq!(fs::read(sync)?, sample());
    Ok(())
}

#[test]
fn both_sides_must_match_the_preview_even_for_an_equivalent_edit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path());
    let path = paths.settings_path();
    paths.ensure_dirs()?;
    let sync = shared(dir.path());
    for direction in [Direction::Import, Direction::Export] {
        for changed in [&path, &sync] {
            fs::write(&path, "{}")?;
            fs::write(&sync, sample())?;
            let (state, mut doc) = profile(paths.clone())?;
            let mut review = Review::open(&state, &doc, sync.clone(), false)?;
            review.direction = direction;
            review.selected.insert("editor.tabSize");
            fs::write(changed, fs::read_to_string(changed)? + "\n")?;
            let originals = (fs::read(&path)?, fs::read(&sync)?);
            assert!(review.apply(&state, &mut doc).is_err());
            assert_eq!((fs::read(&path)?, fs::read(&sync)?), originals);
            assert_eq!(doc.source, "{}");
        }
    }
    Ok(())
}

#[test]
fn locked_open_and_dirty_destinations_never_change() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path());
    let path = paths.settings_path();
    let (mut state, mut doc) = profile(paths)?;
    let sync = shared(dir.path());
    fs::write(&sync, sample())?;
    let mut review = Review::open(&state, &doc, sync.clone(), false)?;
    review.selected.insert("editor.tabSize");
    for file in [&sync, &path] {
        let _lock = EditorWrite::try_begin(file)?;
        assert!(review.apply(&state, &mut doc).is_err());
    }
    doc.draft.push_str("// draft");
    assert!(review.apply(&state, &mut doc).is_err());
    doc.draft = "{}\n".into();
    doc.scope = Scope::Workspace;
    assert!(Review::open(&state, &doc, sync.clone(), false).is_err());
    doc.scope = Scope::User;
    state.open_file(&sync).unwrap();
    assert!(review.apply(&state, &mut doc).is_err());
    assert!(!path.exists());
    assert_eq!(fs::read(sync)?, sample());
    Ok(())
}

#[test]
fn unrecognized_files_and_new_file_collisions_are_never_overwritten() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let sync = shared(dir.path());
    let (state, mut doc) = profile(base(dir.path()))?;
    for name in ["settings.json", "wrong.json", "wrong.vsrustium-settings.json.txt"] {
        assert!(Review::open(&state, &doc, dir.path().join(name), true).is_err());
    }
    let create = Review::open(&state, &doc, sync.clone(), true)?;
    for contents in [vec![], b"unrelated".to_vec(), vec![b' '; FILE_LIMIT as usize + 1]] {
        fs::write(&sync, &contents)?;
        assert!(Review::open(&state, &doc, sync.clone(), false).is_err());
        assert!(Review::open(&state, &doc, sync.clone(), true).is_err());
        assert!(create.apply(&state, &mut doc).is_err());
        assert_eq!(fs::read(&sync)?, contents);
    }
    fs::write(&sync, sample())?;
    assert!(create.apply(&state, &mut doc).is_err());
    assert_eq!(fs::read(&sync)?, sample());
    #[cfg(unix)]
    {
        let other = dir.path().join("other.json");
        fs::rename(&sync, &other)?;
        std::os::unix::fs::symlink(&other, &sync)?;
        assert!(Review::open(&state, &doc, sync.clone(), false).is_err());
        fs::remove_file(&sync)?;
        fs::hard_link(&other, &sync)?;
        assert!(Review::open(&state, &doc, sync.clone(), false).is_err());
    }
    Ok(())
}

#[test]
fn narrow_review_applies_only_the_clicked_visual_preference() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path());
    let path = paths.settings_path();
    let (mut state, _) = profile(paths)?;
    let sync = shared(dir.path());
    let values = json!({"format":FORMAT, "settings":{
        (INLAY_HINTS):"off", (SEMANTIC):false, (PARAMETER_HINTS):false
    }});
    fs::write(&sync, values.to_string())?;
    state.open_settings_tab();
    let ctx = egui::Context::default();
    crate::fonts::install_fonts(&ctx, None);
    click(&ctx, &mut state, 320., "Sync…");
    let id = Scopes::for_state(&state).id();
    let mut page = ctx.data(|d| d.get_temp::<Page>(id)).unwrap();
    let review = Review::open(&state, &page.doc, sync.clone(), false)?;
    page.sync.as_mut().unwrap().review = Some(review);
    ctx.data_mut(|d| d.insert_temp(id, page));
    click(&ctx, &mut state, 320., "Semantic Highlighting\nconfiguredByTheme → false");
    assert!(!path.exists());
    click(&ctx, &mut state, 320., "Apply to User (1)");
    assert_eq!(
        vsr_config::parse_jsonc_value(&fs::read_to_string(path)?)?,
        json!({ (SEMANTIC): false })
    );
    assert_eq!(state.settings.extra[SEMANTIC], false);
    assert_eq!(fs::read_to_string(sync)?, values.to_string());
    Ok(())
}

#[test]
fn narrow_toolbar_preview_cancel_and_confirm_are_distinct_actions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path());
    let path = paths.settings_path();
    let (mut state, _) = profile(paths)?;
    let sync = shared(dir.path());
    fs::write(&sync, sample())?;
    state.open_settings_tab();
    let ctx = egui::Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let id = Scopes::for_state(&state).id();
    for confirm in [false, true] {
        click(&ctx, &mut state, 320., "Sync…");
        let mut page = ctx.data(|d| d.get_temp::<Page>(id)).unwrap();
        let review = Review::open(&state, &page.doc, sync.clone(), false)?;
        page.sync.as_mut().unwrap().review = Some(review);
        ctx.data_mut(|d| d.insert_temp(id, page));
        click(&ctx, &mut state, 320., "Select All");
        assert!(!path.exists());
        if !confirm {
            click(&ctx, &mut state, 320., "User → File");
            let page = ctx.data(|d| d.get_temp::<Page>(id)).unwrap();
            let review = page.sync.unwrap().review.unwrap();
            assert!(review.direction == Direction::Export);
            assert!(review.selected.is_empty());
            assert_eq!(fs::read(&sync)?, sample());
        }
        click(
            &ctx,
            &mut state,
            320.,
            if confirm { "Apply to User (1)" } else { "Back to Settings" },
        );
        assert!(ctx.data(|d| d.get_temp::<Page>(id)).unwrap().sync.is_none());
        assert_eq!(path.exists(), confirm);
    }
    assert_eq!(state.settings.editor_tab_size, 2);
    assert_eq!(
        vsr_config::parse_jsonc_value(&fs::read_to_string(path)?)?,
        json!({"editor.tabSize":2})
    );
    assert_eq!(fs::read(sync)?, sample());
    Ok(())
}
