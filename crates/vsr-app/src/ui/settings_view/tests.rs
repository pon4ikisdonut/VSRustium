use super::*;
use anyhow::Result;
use egui::{Context, Event, PointerButton, Pos2, RawInput};
use std::fs;

#[test]
fn settings_unsaved_json_survives_scope_switches() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let user = dir.path().join("settings.json");
    let project = dir.path().join("project.code-workspace");
    fs::write(&project, r#"{"folders":[{"path":"a"},{"path":"b"}]}"#)?;
    let roots = [(dir.path().join("a"), "Web".into()), (dir.path().join("b"), "API".into())];
    let a = roots[0].0.join(".vscode/settings.json");
    let b = roots[1].0.join(".vscode/settings.json");
    let scopes = Scopes {
        user: user.clone(),
        workspace: Some(project.clone()),
        saved: true,
        folders: &roots,
    };
    let mut page = Page::default();
    let drafts = [(&user, "user"), (&project, "project"), (&a, "a"), (&b, "b")];
    for (path, note) in drafts {
        page.switch_scope(path, &scopes);
        page.doc.raw = true;
        page.doc.draft = format!("{{ // unfinished {note}");
    }
    for (path, note) in drafts {
        page.switch_scope(path, &scopes);
        assert!(page.doc.raw);
        assert_eq!(page.doc.draft, format!("{{ // unfinished {note}"));
        assert_eq!(page.drafts.len(), 3);
    }
    assert!(!a.exists() && !b.exists() && !user.exists());
    assert_eq!(fs::read_to_string(&project)?, r#"{"folders":[{"path":"a"},{"path":"b"}]}"#);
    Ok(())
}

fn state_in(dir: &Path) -> Result<VsrAppState> {
    let mut state = VsrAppState::new(None, crate::LogBuffer::default())?;
    state.paths =
        vsr_core::AppPaths::from_root_dirs(dir.join("config"), dir.join("data"), dir.join("cache"));
    let file = dir.join("project.code-workspace");
    fs::write(
        &file,
        r#"{ // roots
        "folders":[{"path":"a"},{"path":"b"}],
        "settings":{"workbench.colorTheme":"Default Dark Modern","editor.insertSpaces":false}
    }"#,
    )?;
    state.workspace_file = Some(file);
    state.folders = vec![(dir.join("a"), "Frontend".into()), (dir.join("b"), "Backend".into())];
    Ok(state)
}

#[test]
fn file_icon_theme_respects_workspace_and_preserves_user_drafts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut state = state_in(dir.path())?;
    let project = state.workspace_file.clone().unwrap();
    let workspace = r#"{"folders":[],"settings":{"workbench.iconTheme":"../../untrusted.json"}}"#;
    fs::write(&project, workspace)?;
    state.reload_workspace_settings();
    assert_eq!(state.settings.workbench_icon_theme.as_deref(), Some("../../untrusted.json"));
    assert_eq!(state.palette.file_icons, FileIconTheme::Seti);
    let ctx = Context::default();
    save_icon_theme(&mut state, &ctx, FileIconTheme::Minimal)?;
    let user = state.paths.settings_path();
    let text = fs::read_to_string(&user)?;
    assert_eq!(vsr_config::parse_jsonc_value(&text)?["workbench.iconTheme"], "vsrustium-minimal");
    assert_eq!(state.palette.file_icons, FileIconTheme::Seti);
    assert!(state.status_toast.as_ref().unwrap().message.contains("Workspace"));
    assert_eq!(fs::read_to_string(&project)?, workspace);

    fs::write(&project, r#"{"folders":[],"settings":{"workbench.iconTheme":null}}"#)?;
    state.reload_workspace_settings();
    assert_eq!(state.palette.file_icons, FileIconTheme::Hidden);
    let scopes = Scopes::for_state(&state);
    let mut page = Page::default();
    page.switch_scope(&user, &scopes);
    page.doc.draft.push_str(" // draft");
    page.switch_scope(&project, &scopes);
    ctx.data_mut(|d| d.insert_temp(scopes.id(), page));
    assert!(save_icon_theme(&mut state, &ctx, FileIconTheme::Seti).is_err());
    assert!(user_draft_pending(&state, &ctx));
    assert_eq!(fs::read_to_string(&user)?, text);
    assert_eq!(state.palette.file_icons, FileIconTheme::Hidden);
    Ok(())
}

#[test]
fn theme_updates_existing_workspace_override_unless_its_draft_is_dirty() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let state = state_in(dir.path())?;
    let ctx = Context::default();
    let scopes = Scopes::for_state(&state);
    let project = scopes.workspace.as_ref().unwrap();
    let source = fs::read_to_string(project)?;
    save_theme(&state, &ctx, "Default Light Modern")?;
    let updated = source.replace("Dark", "Light");
    assert_eq!(fs::read_to_string(project)?, updated);
    let mut page = Page::default();
    page.switch_scope(project, &scopes);
    page.doc.draft.push_str(" // draft");
    page.switch_scope(&scopes.user, &scopes);
    ctx.data_mut(|d| d.insert_temp(scopes.id(), page));
    assert!(save_theme(&state, &ctx, "Default Dark Modern").is_err());
    assert_eq!(fs::read_to_string(project)?, updated);
    assert!(!scopes.user.exists());
    Ok(())
}

pub(super) fn click(ctx: &Context, state: &mut VsrAppState, width: f32, label: &str) {
    let mut frame = |events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 780.))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(state, ui));
        })
    };
    frame(Vec::new());
    let output = frame(Vec::new());
    let pos = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                let center = t.visual_bounding_rect().center();
                assert!(s.clip_rect.contains(center), "clipped settings control {label}");
                Some(center)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing settings control {label}"));
    for pressed in [true, false] {
        frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
}

#[test]
fn empty_selection_clipboard_defaults_on_and_can_only_be_changed_by_the_user() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut state = state_in(dir.path())?;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let key = "editor.emptySelectionClipboard";
    let setting = SETTINGS.iter().find(|s| s.key == key).unwrap();
    assert!(Scope::User.supports(key));
    for scope in [Scope::Workspace, Scope::SavedWorkspace, Scope::Folder] {
        assert!(!scope.supports(key));
    }
    let scopes = Scopes::for_state(&state);
    let mut page = Page { query: format!("@id:{key}"), ..Default::default() };
    page.switch_scope(&scopes.user, &scopes);
    assert_eq!(page.doc.values[key], true);
    ctx.data_mut(|d| d.insert_temp(scopes.id(), page));
    click(&ctx, &mut state, 910., setting.description);
    assert_eq!(
        vsr_config::parse_jsonc_value(&fs::read_to_string(state.paths.settings_path())?)?[key],
        false
    );
    assert!(!state.settings.editor_empty_selection_clipboard);
    Ok(())
}

#[test]
fn tab_label_format_round_trips_from_workbench_to_settings_json() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut state = state_in(dir.path())?;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let key = "workbench.editor.labelFormat";
    let scopes = Scopes::for_state(&state);
    let mut page = Page { query: format!("@id:{key}"), ..Default::default() };
    page.switch_scope(&scopes.user, &scopes);
    ctx.data_mut(|d| d.insert_temp(scopes.id(), page));
    let user = scopes.user;
    for (from, to) in
        [("default", "short"), ("short", "medium"), ("medium", "long"), ("long", "default")]
    {
        click(&ctx, &mut state, 540., from);
        click(&ctx, &mut state, 540., to);
        assert_eq!(vsr_config::parse_jsonc_value(&fs::read_to_string(&user)?)?[key], to);
        assert_eq!(state.settings.extra[key], to);
    }
    Ok(())
}

#[test]
fn semantic_highlighting_control_writes_a_boolean_or_the_theme_mode() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut state = state_in(dir.path())?;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let scopes = Scopes::for_state(&state);
    let mut page = Page { query: format!("@id:{SEMANTIC}"), ..Default::default() };
    page.switch_scope(&scopes.user, &scopes);
    ctx.data_mut(|d| d.insert_temp(scopes.id(), page));
    let user = scopes.user;
    for (from, to, expected) in [
        ("configuredByTheme", "false", Value::Bool(false)),
        ("false", "true", Value::Bool(true)),
        ("true", "configuredByTheme", Value::from("configuredByTheme")),
    ] {
        click(&ctx, &mut state, 540., from);
        click(&ctx, &mut state, 540., to);
        assert_eq!(vsr_config::parse_jsonc_value(&fs::read_to_string(&user)?)?[SEMANTIC], expected);
    }
    Ok(())
}

#[test]
fn emmet_search_counts_only_the_user_control_and_saves_it_in_the_profile() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut state = state_in(dir.path())?;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let user = state.paths.settings_path();
    let workspace = state.workspace_file.clone().unwrap();
    let original = fs::read(&workspace)?;
    let folder = dir.path().join("a/.vscode/settings.json");
    let setting = SETTINGS.iter().find(|s| s.key == crate::emmet::TRIGGER_ON_TAB).unwrap();
    for path in [&workspace, &folder, &user] {
        let scopes = Scopes::for_state(&state);
        let mut page = Page { query: "emmet".into(), ..Default::default() };
        page.switch_scope(path, &scopes);
        ctx.data_mut(|d| d.insert_temp(scopes.id(), page));
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(910., 700.))),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(&mut state, ui));
        });
        let has = |label: &str| {
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label))
        };
        assert!(has(if path == &user { "1 result" } else { "0 results" }));
        assert_eq!(has(setting.name), path == &user);
    }
    click(&ctx, &mut state, 910., setting.description);
    assert_eq!(vsr_config::parse_jsonc_value(&fs::read_to_string(user)?)?[setting.key], true);
    assert_eq!(state.settings.extra.get(setting.key), Some(&Value::Bool(true)));
    assert_eq!(fs::read(workspace)?, original);
    assert!(!folder.exists());
    Ok(())
}

#[test]
fn folder_selector_and_checkbox_target_only_the_chosen_root_even_in_a_narrow_pane() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut state = state_in(dir.path())?;
    let file = dir.path().join("project.code-workspace");
    let source = fs::read_to_string(&file)?;
    for (width, selector, name, folder) in
        [(850., "Folder", "Backend", "b"), (320., "User", "Frontend", "a")]
    {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        click(&ctx, &mut state, width, selector);
        click(&ctx, &mut state, width, name);
        let id = Scopes::for_state(&state).id();
        let doc = ctx.data(|d| d.get_temp::<Page>(id)).unwrap().doc;
        let path = dir.path().join(folder).join(".vscode/settings.json");
        assert_eq!(doc.path, path);
        assert_eq!(doc.values["editor.insertSpaces"], false);
        assert!(!path.exists());
        click(&ctx, &mut state, width, "Insert spaces when pressing Tab.");
        assert_eq!(
            vsr_config::parse_jsonc_value(&fs::read_to_string(path)?)?,
            serde_json::json!({"editor.insertSpaces":true})
        );
        assert_eq!(fs::read_to_string(&file)?, source);
        assert!(!state.paths.settings_path().exists());
    }
    Ok(())
}
