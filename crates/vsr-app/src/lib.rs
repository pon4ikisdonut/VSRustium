//! Native Rust desktop IDE library exposing headless state & smoke tests.

pub mod actions;
pub mod app;
mod compare_saved;
mod containers;
mod custom_themes;
pub mod dap_host;
mod emmet;
mod file_access;
mod folder_settings;
pub mod fonts;
pub mod git_roots;
mod history;
mod host;
mod install;
mod jsonc;
mod keybindings;
mod launch;
mod line_diff;
pub mod log_buffer;
pub mod lsp_host;
mod marketplace;
mod merge;
mod multi;
mod notebook;
mod preview;
mod profiles;
mod remote;
mod session;
pub mod snippets;
pub mod state;
mod system_curl;
mod tasks;
mod testing;
pub mod theme;
pub mod ui;
mod updates;

pub use app::VsrApp;
pub use log_buffer::{LogBuffer, LogEntry, LogLevel, OutputLogLayer};
pub use state::VsrAppState;
pub use updates::manifest::{
    verify_update, verify_update_asset, UpdateChannel, UpdateTarget, VerifiedPackage,
};

/// Executes the headless smoke test verifying all wired subsystems without a display server.
pub fn run_smoke_test() -> anyhow::Result<String> {
    VsrAppState::run_smoke_test()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_smoke_test_passes() {
        let out = run_smoke_test().expect("smoke test should succeed");
        assert!(out.starts_with("OK"), "unexpected smoke test output: {out}");
    }

    #[test]
    fn theme_palette_converts_all_builtin_themes() {
        for theme in vsr_config::builtin_themes() {
            let palette = theme::ThemePalette::from_theme(&theme);
            assert_eq!(palette.name, theme.name);
            let _ = palette.highlight_color(vsr_syntax::HighlightKind::Keyword);
            let _ = palette.bracket_color(0);
            let _ = palette.diagnostic_color(vsr_core::DiagnosticSeverity::Error);
        }
    }

    #[test]
    fn state_opens_and_closes_tabs_cleanly() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        let id = state.new_untitled_tab();
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.active_tab, Some(id));
        state.close_tab(id);
        assert!(state.tabs.is_empty());
        assert_eq!(state.active_tab, None);
    }

    #[test]
    fn snippet_tab_handler_expands_and_finishes_at_zero() {
        let mut state = VsrAppState::new(None, LogBuffer::default()).expect("state init");
        state.snippets = std::collections::BTreeMap::from([(
            "rust-fn".to_owned(),
            vsr_config::Snippet {
                prefix: vsr_config::SnippetPrefix::Single("fn".to_owned()),
                body: vsr_config::SnippetBody::Line("fn ${1:name}$0".to_owned()),
                description: None,
                scope: Some("rust".to_owned()),
            },
        )]);
        state.new_untitled_tab();
        {
            let doc = state.active_doc_mut().expect("active editor");
            doc.language = vsr_core::LanguageId::Rust;
            doc.insert_text("fn");
        }

        assert!(state.handle_snippet_tab(0, false));
        assert_eq!(state.active_doc().expect("active editor").buffer.text(), "fn name");
        assert!(state.snippet_session.is_some());
        assert!(state.handle_snippet_tab(0, false));
        assert!(state.snippet_session.is_none());
        assert_eq!(state.active_doc().expect("active editor").buffer.text(), "fn name");

        // Reverse Tab without an active session is a dedent fallback, not a
        // second snippet expansion.
        {
            let doc = state.active_doc_mut().expect("active editor");
            doc.replace_all_text("fn");
            doc.cursors = vec![vsr_editor::Cursor::collapsed(2)];
        }
        assert!(!state.handle_snippet_tab(0, true));
        assert_eq!(state.active_doc().expect("active editor").buffer.text(), "fn");
    }
}
