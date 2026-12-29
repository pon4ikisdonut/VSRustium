use super::document::{format_sequence, parse_keys, Change, Document, Source};
use crate::state::{TabContent, VsrAppState};
use crate::{actions::execute_command, LogBuffer};
use anyhow::Result;
use std::fs;
use vsr_config::KeybindingMatcher;

fn setup() -> Result<(tempfile::TempDir, VsrAppState)> {
    let root = tempfile::tempdir()?;
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.path().join("config"),
        root.path().join("data"),
        root.path().join("cache"),
    );
    fs::create_dir_all(paths.keybindings_path().parent().unwrap())?;
    let state = VsrAppState::new_with_paths(None, LogBuffer::default(), paths)?;
    Ok((root, state))
}

const OPEN: &str = "workbench.action.quickOpen";

fn index(doc: &Document, id: &str) -> usize {
    doc.rows.iter().position(|r| r.command.as_str() == id).unwrap()
}

#[test]
fn graphical_editor_reuses_its_tab_and_leaves_json_untouched() -> Result<()> {
    let (_dir, mut state) = setup()?;
    let ctx = egui::Context::default();
    let command = "workbench.action.openGlobalKeybindings";
    execute_command(&mut state, &ctx, command);
    let tab = state.active_tab.unwrap();
    state.new_untitled_tab();
    execute_command(&mut state, &ctx, command);
    assert_eq!(state.active_tab, Some(tab));
    assert!(matches!(state.active_tab_ref().unwrap().content, TabContent::Shortcuts));
    assert_eq!(state.tabs.len(), 2);
    assert!(!state.paths.keybindings_path().exists());
    crate::fonts::install_fonts(&ctx, None);
    for width in [790., 280., 204., 530.] {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 320.))),
            ..Default::default()
        };
        let result = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                super::show(&mut state, ui, tab, true);
            });
        });
        assert!(!result.shapes.is_empty());
    }
    assert!(!state.paths.keybindings_path().exists());
    Ok(())
}

#[test]
fn assign_remove_then_reset_an_unbound_default() -> Result<()> {
    let (_dir, mut state) = setup()?;
    let mut doc = Document::load(state.paths.keybindings_path())?;
    let old = index(&doc, OPEN);
    assert_eq!(doc.rows[old].keys, "Ctrl+P");
    assert_eq!(doc.rows[old].source, Source::Default);
    let keys = "ctrl+alt+k ctrl+p";
    doc.apply(&mut state, old, Change::Assign(keys.into()))?;
    let custom = index(&doc, OPEN);
    assert_eq!(doc.rows[custom].keys.to_ascii_lowercase(), keys);
    assert_eq!(doc.rows[custom].source, Source::User(1));
    assert!(doc.rows[custom].customized);
    assert_eq!(state.keybindings.rules(), vsr_config::load_keybindings(&doc.path)?.rules());
    doc.apply(&mut state, custom, Change::Remove)?;
    let unbound = index(&doc, OPEN);
    assert_eq!(doc.rows[unbound].source, Source::Unassigned);
    assert!(doc.rows[unbound].customized);
    doc.apply(&mut state, unbound, Change::Reset)?;
    assert_eq!(state.keybindings.rules(), KeybindingMatcher::with_defaults().rules());
    assert!(!doc.rows[index(&doc, OPEN)].customized);
    assert!(fs::read_to_string(&doc.path)?.contains("// Add keyboard shortcuts"));
    Ok(())
}

#[test]
fn custom_edit_preserves_jsonc_and_reloads_a_clean_editor() -> Result<()> {
    let (_dir, mut state) = setup()?;
    let path = state.paths.keybindings_path();
    let input = concat!(
        "\u{feff}// ショートカット\r\n[\r\n",
        r#"    {"command":"ours","args":{"key":0},"k\u0065y": /* key */ "ctrl+k a","when":"editorTextFocus"},"#,
        "\r\n",
        r#"    {"command":"other","key":"ctrl+alt+4"}, // keep"#,
        "\r\n]\r\n"
    );
    fs::write(&path, input)?;
    state.open_file(&path);
    let mut doc = Document::load(path.clone())?;
    let row = index(&doc, "ours");
    doc.apply(&mut state, row, Change::Assign("ALT+Shift+J".into()))?;
    let expected = input.replace("ctrl+k a", "shift+alt+j");
    assert_eq!(fs::read_to_string(&path)?, expected);
    let doc_edit = state.active_doc_mut().unwrap();
    assert!(doc_edit.buffer.text().contains("shift+alt+j"));
    doc_edit.insert_text("dirty");
    let err = doc.apply(&mut state, row, Change::Remove).unwrap_err();
    assert!(err.to_string().contains("Save or revert"));
    assert_eq!(fs::read_to_string(&path)?, expected);
    Ok(())
}

#[test]
fn refuse_stale_profile_and_invalid_json_without_losing_good_shortcuts() -> Result<()> {
    let (dir, mut state) = setup()?;
    let path = state.paths.keybindings_path();
    let mut doc = Document::load(path.clone())?;
    let row = index(&doc, OPEN);
    let previous = state.keybindings.clone();
    fs::write(&path, "[/* written after page opened */]")?;
    assert!(doc.apply(&mut state, row, Change::Remove).is_err());
    let mut doc = Document::load(path.clone())?;
    fs::write(&path, "[{")?;
    assert!(Document::load(path.clone()).is_err());
    assert!(doc.apply(&mut state, row, Change::Remove).is_err());
    assert_eq!(fs::read_to_string(&path)?, "[{");
    state.paths.config_dir = dir.path().join("second");
    assert!(doc.apply(&mut state, row, Change::Remove).is_err());
    assert!(!state.paths.keybindings_path().exists());
    assert_eq!(state.keybindings.rules(), previous.rules());
    Ok(())
}

#[test]
fn overlap_check_covers_shorter_and_longer_sequences_and_exact_matches() -> Result<()> {
    let (_dir, state) = setup()?;
    let doc = Document::load(state.paths.keybindings_path())?;
    let row = index(&doc, OPEN);
    let find = |keys: &str| doc.conflicts(row, &parse_keys(keys).unwrap());
    assert!(find("ctrl+p").is_empty());
    assert!(find("ctrl+k").iter().any(|r| r.keys == "Ctrl+K Ctrl+S"));
    assert!(find("ctrl+s ctrl+x").iter().any(|r| r.keys == "Ctrl+S"));
    assert!(find("ctrl+s").iter().any(|r| r.when.is_some()));
    for invalid in ["ctrl", "bad+u", "ctrl+", "ctrl+no_such_key", "ctrl++a", "+++", " "] {
        assert!(parse_keys(invalid).is_err(), "{invalid}");
    }
    for valid in ["Ctrl++", "Ctrl+K Ctrl+S", "F12", "shift+\\", "ctrl+'"] {
        let decoded = parse_keys(valid)?;
        assert_eq!(parse_keys(&format_sequence(&decoded))?, decoded);
    }
    Ok(())
}

#[test]
fn built_in_quit_can_be_rebound_removed_and_reset_without_a_hidden_fallback() -> Result<()> {
    let (_dir, mut state) = setup()?;
    let mut doc = Document::load(state.paths.keybindings_path())?;
    let id = "workbench.action.quit";
    let quit = vsr_config::KeyChord::parse("Ctrl+Q")?;
    let row = index(&doc, id);
    assert_eq!(doc.rows[row].source, Source::Fallback);
    doc.apply(&mut state, row, Change::Assign("ctrl+alt+q".into()))?;
    assert_eq!(doc.rows[index(&doc, id)].keys, "Ctrl+Alt+Q");
    assert_eq!(doc.rows.iter().filter(|r| r.command.as_str() == id).count(), 1);
    assert!(state.keybindings.fallback_removed(&quit, id));
    assert!(vsr_config::load_keybindings(&doc.path)?.fallback_removed(&quit, id));
    let current = index(&doc, id);
    doc.apply(&mut state, current, Change::Remove)?;
    let unassigned = index(&doc, id);
    assert_eq!(doc.rows[unassigned].source, Source::Unassigned);
    doc.apply(&mut state, unassigned, Change::Reset)?;
    assert_eq!(doc.rows[index(&doc, id)].source, Source::Fallback);
    assert_eq!(state.keybindings, KeybindingMatcher::with_defaults());
    Ok(())
}

#[cfg(unix)]
#[test]
fn replacing_keybindings_with_a_link_never_detaches_or_modifies_the_target() -> Result<()> {
    let (root, mut state) = setup()?;
    let path = state.paths.keybindings_path();
    let outside = root.path().join("other.json");
    fs::write(&path, "[]")?;
    fs::write(&outside, "[]")?;
    let mut doc = Document::load(path.clone())?;
    let row = index(&doc, OPEN);
    fs::remove_file(&path)?;
    std::os::unix::fs::symlink(&outside, &path)?;
    assert!(Document::load(path.clone()).is_err());
    assert!(doc.apply(&mut state, row, Change::Remove).is_err());
    assert!(path.is_symlink());
    fs::remove_file(&path)?;
    fs::hard_link(&outside, &path)?;
    assert!(Document::load(path.clone()).is_err());
    assert!(doc.apply(&mut state, row, Change::Remove).is_err());
    assert_eq!(fs::read_to_string(&outside)?, "[]");
    Ok(())
}

#[test]
fn menu_and_palette_follow_the_actual_binding_without_a_stale_hint() -> Result<()> {
    let mut keys = KeybindingMatcher::with_defaults();
    let palette = "workbench.action.showCommands";
    let quit = "workbench.action.quit";
    assert_eq!(super::hint(&keys, palette, "F1").as_deref(), Some("F1"));
    assert_eq!(super::hint(&keys, palette, "Ctrl+Shift+P").as_deref(), Some("Ctrl+Shift+P"));
    keys.extend_from_jsonc(
        r#"[
        {"key":"ctrl+p", "command":"-workbench.action.quickOpen"},
        {"key":"ctrl+q", "command":"-workbench.action.quit"},
        {"key":"f1", "command":"-workbench.action.showCommands"}
    ]"#,
    )?;
    assert_eq!(super::hint(&keys, OPEN, "Ctrl+P"), None);
    assert_eq!(super::hint(&keys, quit, "Ctrl+Q"), None);
    assert_eq!(super::hint(&keys, palette, "F1").as_deref(), Some("Ctrl+Shift+P"));
    keys.extend_from_jsonc(
        r#"[{"key":"ctrl+alt+k ctrl+o","command":"workbench.action.quickOpen"}]"#,
    )?;
    assert_eq!(super::hint(&keys, OPEN, "Ctrl+P").as_deref(), Some("Ctrl+Alt+K Ctrl+O"));
    keys.extend_from_jsonc(r#"[{"key":"ctrl+alt+k", "command":"workbench.action.files.save"}]"#)?;
    assert_eq!(super::hint(&keys, OPEN, "Ctrl+P"), None);
    Ok(())
}

#[test]
fn shortcut_editor_rejects_oversized_documents() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("keybindings.json");
    fs::write(&path, format!("[]{}", " ".repeat(vsr_config::MAX_CONFIG_BYTES as usize)))?;
    assert!(Document::load(path).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn shortcut_editor_rejects_linked_parent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let parent = dir.path().join("User");
    std::os::unix::fs::symlink(dir.path(), &parent)?;
    fs::write(dir.path().join("keybindings.json"), "[]")?;
    assert!(Document::load(parent.join("keybindings.json")).is_err());
    Ok(())
}
