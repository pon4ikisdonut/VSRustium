//! User keyboard shortcuts are edited in the standard JSONC editor.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use vsr_core::NotificationLevel;

use crate::VsrAppState;

const TEMPLATE: &str = r#"// Add keyboard shortcuts here to override the defaults.
[
    // { "key": "ctrl+alt+p", "command": "workbench.action.showCommands" }
]
"#;

fn ensure_file(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::File::create_new(path) {
        Ok(mut file) => file.write_all(TEMPLATE.as_bytes()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

pub(crate) fn open(state: &mut VsrAppState) {
    let path = state.paths.keybindings_path();
    if let Err(err) = ensure_file(&path) {
        state
            .toast(NotificationLevel::Error, format!("Failed to create {}: {err}", path.display()));
        return;
    }
    state.open_file(&path);
}

pub(crate) fn reload_if_needed(state: &mut VsrAppState, saved: &Path) {
    let path = state.paths.keybindings_path();
    // open_file canonicalizes the document path, including symlinked config directories.
    if saved != path && !fs::canonicalize(&path).is_ok_and(|target| target == saved) {
        return;
    }

    // Rebuild from defaults so removing a user rule also removes it from the matcher.
    match vsr_config::load_keybindings(&path) {
        Ok(matcher) => state.keybindings = matcher,
        Err(err) => state.toast(
            NotificationLevel::Error,
            format!("Keyboard shortcuts unchanged. Failed to load keybindings.json: {err}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{actions::execute_command, LogBuffer};
    use vsr_config::KeybindingMatcher;

    fn test_state(dir: &Path) -> VsrAppState {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state");
        state.paths.config_dir = dir.to_owned();
        state.keybindings = KeybindingMatcher::with_defaults();
        state
    }

    #[test]
    fn command_creates_jsonc_once_and_preserves_user_edits() {
        let dir = tempfile::tempdir().expect("config");
        let mut state = test_state(dir.path());
        let ctx = egui::Context::default();
        let command = "workbench.action.openGlobalKeybindings";
        execute_command(&mut state, &ctx, command);
        let path = state.paths.keybindings_path();
        assert_eq!(state.active_doc().expect("editor").buffer.text(), TEMPLATE);
        assert_eq!(
            vsr_config::load_keybindings(&path).expect("valid JSONC").rules(),
            state.keybindings.rules()
        );

        state.close_tab(state.active_tab.expect("tab"));
        let custom = "[/* user comment */]";
        fs::write(&path, custom).expect("existing config");
        execute_command(&mut state, &ctx, command);
        assert_eq!(state.active_doc().expect("editor").buffer.text(), custom);
        state.active_doc_mut().expect("editor").replace_all_text("[]");
        execute_command(&mut state, &ctx, command);
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.active_doc().expect("editor").buffer.text(), "[]");
        assert_eq!(fs::read_to_string(path).expect("read"), custom);
    }

    #[test]
    fn saving_replaces_overrides_only_on_valid_user_config() {
        let dir = tempfile::tempdir().expect("config");
        let mut state = test_state(dir.path());
        let defaults = state.keybindings.clone();
        let path = state.paths.keybindings_path();
        fs::create_dir_all(path.parent().expect("user directory")).expect("mkdir");
        let tab = state.new_untitled_tab();
        state.active_doc_mut().expect("editor").replace_all_text(
            r#"[
            { "key": "ctrl+p", "command": "-workbench.action.quickOpen" },
            { "key": "ctrl+alt+p", "command": "workbench.action.quickOpen" },
        ]"#,
        );
        assert!(state.save_tab_as(tab, path));
        let custom = state.keybindings.clone();
        assert_ne!(custom.rules(), defaults.rules());
        assert_eq!(custom.len(), defaults.len());

        state.active_doc_mut().expect("editor").replace_all_text("[{");
        assert!(state.save_tab(tab));
        assert_eq!(state.keybindings.rules(), custom.rules());
        assert_eq!(state.status_toast.as_ref().expect("error").level, NotificationLevel::Error);

        state.active_doc_mut().expect("editor").replace_all_text("[]");
        assert!(state.save_tab(tab));
        assert_eq!(state.keybindings.rules(), defaults.rules());

        state.active_doc_mut().expect("editor").replace_all_text("[{");
        assert!(state.save_tab_as(tab, dir.path().join("keybindings.json")));
        assert_eq!(state.status_toast.as_ref().expect("saved").level, NotificationLevel::Info);
    }
}
