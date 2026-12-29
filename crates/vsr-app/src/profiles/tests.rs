use super::*;
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect};

mod rename;
mod templates;

fn picker() -> Dialog {
    Dialog {
        names: vec!["Default".into(), "Backend".into()],
        selected: "Default".into(),
        reopen: true,
        ..Dialog::default()
    }
}

#[test]
fn same_workspace_has_independent_settings_and_recovery_per_profile() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let base = AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"));
    base.ensure_dirs()?;
    let work = base.create_profile("Команда")?;
    let project = root.join("project");
    std::fs::create_dir(&project)?;
    let settings = r#"{"editor.tabSize": 2}"#;
    std::fs::write(base.settings_path(), settings)?;
    std::fs::write(work.settings_path(), r#"{"editor.tabSize": 6}"#)?;
    let window = |paths: &AppPaths| -> Result<VsrAppState> {
        let mut state = VsrAppState::new_with_paths(
            Some(project.clone()),
            crate::LogBuffer::default(),
            paths.clone(),
        )?;
        crate::session::begin(&mut state);
        Ok(state)
    };
    let mut team = window(&work)?;
    assert_eq!(team.paths.profile_name(), "Команда");
    assert_eq!(team.settings.editor_tab_size, 6);
    assert!(team.hot_exit_enabled);
    team.new_untitled_tab();
    team.active_doc_mut().expect("untitled file").insert_text("private draft");
    crate::session::save(&team)?;
    let personal = window(&base)?;
    assert_eq!(personal.paths.profile_name(), AppPaths::DEFAULT_PROFILE);
    assert_eq!(personal.settings.editor_tab_size, 2);
    assert!(personal.hot_exit_enabled);
    assert!(personal.active_doc().is_none());
    assert_eq!(team.workspace_id(), personal.workspace_id());
    assert!(team.workspace_id().is_some());
    assert!(!window(&work)?.hot_exit_enabled, "the original window owns recovery");
    team.settings.editor_tab_size = 3;
    team.persist_settings();
    assert_eq!(std::fs::read_to_string(base.settings_path())?, settings);
    drop(team);
    let restored = window(&base.open_profile("Команда")?)?;
    assert_eq!(restored.settings.editor_tab_size, 3);
    let doc = restored.active_doc().expect("restored draft");
    assert!(doc.is_dirty());
    assert_eq!(doc.buffer.text(), "private draft");
    assert!(personal.active_doc().is_none());
    Ok(())
}

#[test]
fn new_window_receives_a_single_literal_profile_and_workspace() -> Result<()> {
    let mut dialog = picker();
    dialog.draft = "工作 A & B".into();
    let path = Path::new("--test & data/project.code-workspace");
    let request = dialog.selection(Workspace::Local(path))?;
    assert!(request.create);
    let cmd = request.command(Path::new("editor.exe"));
    assert_eq!(cmd.as_std().get_program(), "editor.exe");
    assert_eq!(
        cmd.as_std().get_args().collect::<Vec<_>>(),
        ["--new-window", "--profile", "工作 A & B", "--", "--test & data/project.code-workspace"]
    );
    for kind in [Workspace::Mounted, Workspace::Empty, Workspace::Unsaved] {
        assert!(dialog.selection(kind)?.workspace.is_none());
    }
    dialog.reopen = false;
    assert!(dialog.selection(Workspace::Local(path))?.workspace.is_none());
    for invalid in ["DEFAULT", "Backend", "../bad"] {
        dialog.draft = invalid.into();
        assert!(dialog.selection(Workspace::Empty).is_err());
    }
    Ok(())
}

fn click(ctx: &Context, dialog: &mut Dialog, target: &str) -> Action {
    click_at_size(ctx, dialog, target, egui::vec2(640., 420.))
}

fn click_at_size(ctx: &Context, dialog: &mut Dialog, target: &str, size: egui::Vec2) -> Action {
    let mut action = Action::None;
    let mut frame = |events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            events,
            ..RawInput::default()
        };
        ctx.run(input, |ctx| {
            action = egui::Modal::new(egui::Id::new("chooser"))
                .frame(egui::Frame::popup(&ctx.style()).inner_margin(16))
                .show(ctx, |ui| dialog.draw(ui, "Default", Workspace::Local(Path::new("project"))))
                .inner;
        })
    };
    frame(Vec::new());
    let output = frame(Vec::new());
    let pos = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == target => {
                let pos = t.visual_bounding_rect().center();
                assert!(s.clip_rect.contains(pos), "{target} should be visible");
                Some(pos)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {target}"));
    for pressed in [true, false] {
        frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    action
}

#[test]
fn unsaved_changes_to_a_named_workspace_do_not_reopen_stale_folders() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let workspace = root.join("named.code-workspace");
    std::fs::create_dir(root.join("src"))?;
    std::fs::write(&workspace, r#"{"folders":[{"path":"src","name":"Library"}]}"#)?;
    let paths =
        AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.open_workspace(&workspace);
    assert!(matches!(Workspace::current(&state), Workspace::Local(p) if p == workspace));
    state.folders[0].1 = "Client".to_owned();
    let current = Workspace::current(&state);
    assert!(matches!(current, Workspace::Unsaved));
    assert!(picker().selection(current)?.workspace.is_none());
    Ok(())
}

#[test]
fn selected_profile_uses_the_theme_foreground_and_keeps_the_draft_notice_legible() {
    for mut visuals in [egui::Visuals::dark(), egui::Visuals::light()] {
        let selected = egui::Color32::from_rgb(231, 194, 123);
        let normal = egui::Color32::from_rgb(157, 171, 187);
        visuals.selection.stroke.color = selected;
        visuals.override_text_color = Some(normal);
        let ctx = Context::default();
        ctx.set_visuals(visuals);
        let mut dialog = picker();
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                dialog.draw(ui, "Default", Workspace::Unsaved);
            });
        });
        let color = |label: &str| {
            output.shapes.iter().find_map(|item| {
                let egui::Shape::Text(shape) = &item.shape else { return None };
                if shape.galley.text() != label {
                    return None;
                }
                let formatted = shape.galley.job.sections[0].format.color;
                Some(shape.override_text_color.unwrap_or(
                    if formatted == egui::Color32::PLACEHOLDER {
                        shape.fallback_color
                    } else {
                        formatted
                    },
                ))
            })
        };
        assert_eq!(color("Default  (current)"), Some(selected));
        assert_eq!(color("Backend"), Some(normal));
        assert_eq!(color("Unsaved edits stay in this window."), Some(normal));
    }
}

#[test]
fn narrow_dialog_selects_existing_profile_and_can_omit_the_workspace() {
    let ctx = Context::default();
    let mut dialog = picker();
    click(&ctx, &mut dialog, "Backend");
    assert_eq!(dialog.selected, "Backend");
    click(&ctx, &mut dialog, "Reopen the saved workspace or folder");
    let Action::Open(request) = click(&ctx, &mut dialog, "Open in New Window") else {
        panic!("expected launch request")
    };
    assert!(!request.create);
    assert_eq!(request.name, "Backend");
    assert!(request.workspace.is_none());
    dialog.draft = "Frontend".into();
    let Action::Open(request) = click(&ctx, &mut dialog, "Create and Open in New Window") else {
        panic!("expected creation request")
    };
    assert!(request.create);
    assert_eq!(request.name, "Frontend");
    assert!(matches!(click(&ctx, &mut dialog, "Cancel"), Action::Cancel));
}

#[test]
fn filtering_profiles_prevents_opening_a_hidden_selection() {
    let mut dialog = picker();
    dialog.names.push("Команда".into());
    dialog.filter = " МАНД ".into();
    assert!(dialog.selection(Workspace::Empty).is_err());
    dialog.selected = "Команда".into();
    assert_eq!(dialog.selection(Workspace::Empty).unwrap().name, "Команда");
    dialog.filter.clear();
    assert!(dialog.matches_filter("Default"));
}
