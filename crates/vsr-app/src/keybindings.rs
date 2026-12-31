//! Keyboard Shortcuts and the user keybindings.json editor share a matcher.

mod document;
pub(crate) use document::{append_rules, format_sequence};
mod view;
pub(crate) use view::{capture, paint_caps, show};
#[cfg(test)]
mod view_tests;

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use vsr_core::NotificationLevel;

use crate::VsrAppState;

/// Restrict copied shortcuts to keys that can be recorded by this window.
pub(crate) fn portable_keys(input: &str) -> Option<String> {
    if input.len() > 128 {
        return None;
    }
    let sequence = document::parse_keys(input).ok()?;
    (sequence.len() <= 2).then(|| document::format_sequence(&sequence))
}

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

/// Keep menu and Command Palette hints in sync with the matcher. Prefer a
/// user override, then the menu's original chord if it still exists (e.g.
/// Help uses F1, while View advertises Ctrl+Shift+P for the same command).
pub(crate) fn hint(
    matcher: &vsr_config::KeybindingMatcher,
    id: &str,
    printed: &str,
) -> Option<String> {
    use std::sync::LazyLock;
    use vsr_config::{KeyChord, KeybindingMatcher};
    static DEFAULTS: LazyLock<KeybindingMatcher> = LazyLock::new(KeybindingMatcher::with_defaults);
    let rules = matcher.rules();
    let mut best = None;
    let pane = crate::app::terminal_pane_chord(id);
    for (i, rule) in rules.iter().enumerate().rev().filter(|(_, r)| r.command.as_str() == id) {
        // A later exact match wins. For overlapping sequences, mirror
        // dispatch's priority for longer bindings over built-in defaults.
        let default_pane = pane && DEFAULTS.rules().contains(rule);
        if rules.iter().enumerate().any(|(j, r)| {
            // Every pane default requires terminalFocus, plus narrower checks.
            let covers_pane = default_pane && r.when.as_deref() == Some("terminalFocus");
            if r.when.is_some() && r.when != rule.when && !covers_pane {
                return false;
            }
            if rule.chords == r.chords {
                return i < j;
            }
            if rule.chords.starts_with(&r.chords) {
                return !crate::app::prefers_longer_chord(r.command.as_str());
            }
            r.chords.starts_with(&rule.chords) && crate::app::prefers_longer_chord(id)
        }) {
            continue;
        }
        let text = document::format_sequence(&rule.chords);
        if !DEFAULTS.rules().contains(rule) {
            return short_hint(text);
        }
        // Keep native defaults such as Cmd+Shift+F12 in their advertised
        // order. The shared Ctrl+K prefix also handles Cmd+K on macOS.
        if cfg!(target_os = "macos") && !pane && crate::app::prefers_longer_chord(id) {
            if KeyChord::parse_sequence(printed).is_ok_and(|keys| keys == rule.chords) {
                return short_hint(printed.replace("Ctrl+", "Cmd+"));
            }
            return short_hint(text.replace("Ctrl+", "Cmd+"));
        }
        if text.eq_ignore_ascii_case(printed) {
            return short_hint(text);
        }
        best = Some(text);
    }
    if let Some(text) = best {
        return short_hint(text);
    }
    if let Some(&(name, command)) =
        crate::app::LEGACY_FALLBACK_SHORTCUTS.iter().find(|(_, c)| *c == id)
    {
        let chord = KeyChord::parse(name).ok()?;
        if matcher.fallback_removed(&chord, command)
            || rules.iter().any(|r| r.chords.first() == Some(&chord))
        {
            return None;
        }
        return Some(document::format_sequence(&[chord]));
    }
    // Some widget-local hints do not correspond to a global matcher rule.
    if printed.is_empty() || DEFAULTS.rules().iter().any(|r| r.command.as_str() == id) {
        return None;
    }
    Some(printed.to_owned())
}

fn short_hint(text: String) -> Option<String> {
    (text.len() <= 42 && !text.chars().any(char::is_control)).then_some(text)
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
        let command = "workbench.action.openGlobalKeybindingsFile";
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
