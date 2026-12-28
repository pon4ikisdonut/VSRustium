use super::*;
use crate::lsp_host::sessions::workspace;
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

fn click(ctx: &egui::Context, state: &mut VsrAppState, label: &str) {
    use egui::{vec2, Event, Pos2, RawInput, Rect};
    let mut frame = |events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(860., 680.))),
                events,
                ..Default::default()
            },
            |ctx| crate::ui::overlays::show(state, ctx),
        )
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
            assert!(s.clip_rect.contains(pos));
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
        click(&ctx, &mut state, action);
        assert_eq!(state.lsp_host.local_trusted, enabled);
        assert_eq!(state.overlay, Overlay::None);
    }
}
