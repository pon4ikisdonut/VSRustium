//! The active tab is the target of commands, even when it is on the right.
//! The inactive tab stays in its physical pane as keyboard focus changes.

use super::VsrAppState;

impl VsrAppState {
    pub(crate) fn toggle_split(&mut self) {
        if self.split_editor {
            self.join_editors();
        } else if let Some(id) = self.active_tab {
            self.secondary_tab = Some(id);
            self.right_pane_active = false;
            self.split_editor = true;
        }
    }

    pub(crate) fn join_editors(&mut self) {
        self.secondary_tab = None;
        self.right_pane_active = false;
        self.split_editor = false;
    }

    /// A request for the right group creates a second view only once. Later
    /// requests keep the two tabs in place and transfer keyboard focus.
    pub(crate) fn focus_group(&mut self, right: bool) {
        let Some(id) = self.active_tab else { return };
        if right && !self.split_editor {
            self.toggle_split();
        }
        if right != self.right_pane_active {
            self.focus_other_pane();
        } else {
            self.find_bar.open = false;
            self.find_bar.request_focus = false;
            self.select_tab(id);
        }
    }

    /// Return the visible tabs in screen order, independently of keyboard focus.
    pub(crate) fn split_tabs(&self) -> Option<[u64; 2]> {
        if !self.split_editor {
            return None;
        }
        let mut tabs = [self.active_tab?, self.secondary_tab?];
        if self.right_pane_active {
            tabs.swap(0, 1);
        }
        Some(tabs)
    }

    /// A pointer press can switch sides even if both views share one document.
    pub(crate) fn focus_other_pane(&mut self) {
        let Some(id) = self.secondary_tab.filter(|_| self.split_editor) else { return };
        if self.active_tab == Some(id) {
            self.right_pane_active = !self.right_pane_active;
        }
        self.find_bar.open = false;
        self.find_bar.request_focus = false;
        self.select_tab(id);
    }

    /// Selecting a visible tab follows it. Other tabs replace the focused pane.
    pub(crate) fn select_tab(&mut self, id: u64) {
        if self.active_tab != Some(id) {
            if self.split_editor && self.secondary_tab == Some(id) {
                self.secondary_tab = self.active_tab;
                self.right_pane_active = !self.right_pane_active;
            }
            self.invalidate_snippet_session();
            self.completion_popup = Default::default();
            self.hover_popup = None;
            self.signature_help = None;
            self.active_tab = Some(id);
        }
        self.editor_focused = self.active_doc().is_some();
        self.terminal_focused = false;
        self.debug_console_focused = false;
    }
}
