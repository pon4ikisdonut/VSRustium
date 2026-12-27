//! Native Rust desktop IDE library exposing headless state & smoke tests.

pub mod actions;
pub mod app;
pub mod fonts;
pub mod log_buffer;
pub mod lsp_host;
pub mod state;
pub mod theme;
pub mod ui;

pub use app::VsrApp;
pub use log_buffer::{LogBuffer, LogEntry, LogLevel, OutputLogLayer};
pub use state::VsrAppState;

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
}
