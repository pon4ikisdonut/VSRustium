use super::*;
use crate::lsp_host::sessions::{folders::recorder, workspace};
use std::{fs, sync::Arc};
use vsr_core::LanguageId;

#[test]
fn no_implicit_launch_for_files_commands_or_secondary_routes() {
    let (_temp, mut state, a, b) = workspace();
    let code = b.join("lib.rs");
    fs::write(&code, "fn f() {}\n").unwrap();
    let lang = LanguageId::Rust;
    state.open_file(&code).unwrap();
    assert!(needs_review(&state));
    assert!(state.lsp_host.tracks(&code, lang));
    state.lsp_host.ensure_started(lang);
    state.lsp_host.launch_at((lang, 1), None);
    state.lsp_host.ensure_for(&code, lang);
    assert!(state.lsp_host.sessions.is_empty());
    let generation = state.lsp_host.review_generation;
    state.remove_folder(&a);
    assert!(decide(&mut state, generation, true).is_err());
    assert!(!state.lsp_host.local_trusted);
    assert!(state.lsp_host.sessions.is_empty());
}

#[test]
fn approval_is_window_local_and_scoped_to_native_folder_membership() {
    let (temp, mut state, a, b) = workspace();
    let outside = temp.path().canonicalize().unwrap().join("outside.rs");
    fs::write(&outside, "// unrelated\n").unwrap();
    state.open_file(&outside).unwrap();
    assert!(!state.lsp_host.tracks(&outside, LanguageId::Rust));
    approve(&mut state);
    assert!(state.lsp_host.local_trusted);
    assert!(state.lsp_host.sessions.is_empty());
    state.rename_workspace_folder(&b, "Another name").unwrap();
    assert!(state.lsp_host.local_trusted);
    state.lsp_host.ensure_for(&outside, LanguageId::Rust);
    assert!(state.lsp_host.sessions.is_empty());
    let second_project = temp.path().join("new.code-workspace");
    fs::write(
        &second_project,
        r#"{"folders":[{"path":"alpha"},{"path":"beta","name":"Another name"}]}"#,
    )
    .unwrap();
    assert!(state.open_workspace(&second_project));
    assert!(!state.lsp_host.local_trusted);
    approve(&mut state);
    state.remove_folder(&a);
    assert!(!state.lsp_host.local_trusted);
    state.open_folder(&a);
    assert!(!state.lsp_host.local_trusted);
}

#[test]
fn stopping_local_servers_invalidates_late_replies_and_keeps_container_preference() {
    let (_temp, mut state, a, _) = workspace();
    approve(&mut state);
    let lang = LanguageId::Rust;
    state.lsp_host.sessions.insert((lang, 0), Arc::default());
    state.lsp_host.sessions.insert((lang, 1), Arc::default());
    let late = state.lsp_host.session_at((lang, 1)).unwrap();
    state.lsp_host.container_languages.insert(a.clone(), LanguageId::Python);
    state.lsp_host.sessions.insert((LanguageId::Python, 0), Arc::default());
    let generation = state.lsp_host.review_generation;
    decide(&mut state, generation, false).unwrap();
    assert!(!state.lsp_host.local_trusted);
    assert!(state.lsp_host.session(lang).is_none());
    assert!(late.token.upgrade().is_none());
    assert!(state.lsp_host.session(LanguageId::Python).is_some());
    assert_eq!(state.lsp_host.container_language(&a), Some(LanguageId::Python));
    assert!(decide(&mut state, generation, true).is_err());
}

fn click(
    ctx: &egui::Context,
    state: &mut VsrAppState,
    label: &str,
    size: egui::Vec2,
) -> Vec<String> {
    use egui::{Event, Pos2, RawInput, Rect};
    let screen = Rect::from_min_size(Pos2::ZERO, size);
    let mut frame = |events| {
        ctx.run(RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
            crate::ui::overlays::show(state, ctx)
        })
    };
    frame(vec![]);
    let output = frame(vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|s| {
            let egui::Shape::Text(t) = &s.shape else { return None };
            if t.galley.text() != label {
                return None;
            }
            let pos = t.visual_bounding_rect().center();
            assert!(s.clip_rect.contains(pos) && screen.contains(pos));
            Some(pos)
        })
        .unwrap_or_else(|| panic!("Missing review action {label}"));
    for pressed in [true, false] {
        frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
    output
        .shapes
        .iter()
        .filter_map(|s| {
            let egui::Shape::Text(t) = &s.shape else { return None };
            s.clip_rect
                .contains(t.visual_bounding_rect().center())
                .then(|| t.galley.text().to_owned())
        })
        .collect()
}

#[test]
fn review_requires_an_explicit_click_and_can_be_revoked() {
    let (_temp, mut state, _, _) = workspace();
    let ctx = egui::Context::default();
    for (action, enabled) in
        [("Keep Off", false), ("Trust and Enable", true), ("Stop Local Servers", false)]
    {
        crate::actions::execute_command(&mut state, &ctx, "workbench.action.languageServerTrust");
        assert!(matches!(state.overlay, Overlay::LanguageTrust { .. }));
        click(&ctx, &mut state, action, egui::vec2(860., 680.));
        assert_eq!(state.lsp_host.local_trusted, enabled);
        assert_eq!(state.overlay, Overlay::None);
    }
}

#[test]
fn narrow_review_stops_one_idle_server_without_revoking_trust() {
    let (_temp, mut state, a, _) = workspace();
    let tab = state.open_file(&a.join("test.txt")).unwrap();
    state.toggle_split();
    approve(&mut state);
    let (active, _) = recorder(&mut state, 0, "single");
    let (idle, _) = recorder(&mut state, 1, "single");
    let ctx = egui::Context::default();
    let size = egui::vec2(320., 300.);
    review(&mut state);
    let labels = click(&ctx, &mut state, "Stop Idle", size);
    assert!(labels.iter().any(|label| label.starts_with("#1 · recorder")));
    assert!(labels.iter().any(|label| label.starts_with("#2 · recorder")));
    assert!(labels.iter().any(|label| label == "Active · 1 open file"));
    assert!(labels.iter().any(|label| label == "Idle · 0 open files"));
    assert_eq!(labels.iter().filter(|label| *label == "Stop Idle").count(), 1);
    assert!(matches!(state.overlay, Overlay::LanguageTrust { .. }));
    assert!(state.lsp_host.local_trusted);
    assert!(idle.token.upgrade().is_none());
    assert!(active.token.upgrade().is_some());
    assert_eq!(state.split_tabs(), Some([tab, tab]));
    click(&ctx, &mut state, "Stop Local Servers", size);
    assert!(active.token.upgrade().is_none());
    assert!(!state.lsp_host.local_trusted);
    assert_eq!(state.overlay, Overlay::None);
}

#[test]
fn shared_review_counts_both_folders_and_has_no_idle_button() {
    let (_temp, mut state, a, b) = workspace();
    state.open_file(&a.join("test.txt")).unwrap();
    state.open_file(&b.join("test.txt")).unwrap();
    approve(&mut state);
    let (shared, _) = recorder(&mut state, 0, "multi");
    let ctx = egui::Context::default();
    review(&mut state);
    let labels = click(&ctx, &mut state, "Close", egui::vec2(640., 420.));
    assert!(labels.iter().any(|label| label.contains("All 2 folders")));
    assert!(labels.iter().any(|label| label == "Active · 2 open files"));
    assert!(!labels.iter().any(|label| label == "Stop Idle"));
    assert!(shared.token.upgrade().is_some());
    assert!(state.lsp_host.local_trusted);
}
