//! The active tab is the target of commands, even when it is on the right.
//! The inactive tab stays in its physical pane as keyboard focus changes.

use super::{TabContent, VsrAppState};
use vsr_core::command::editor_groups as group;

/// Physical layout is independent of which group currently owns the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct Layout {
    pub stacked: bool,
    /// Share of the available axis assigned to the first group in thousandths.
    pub first: u16,
}

impl Default for Layout {
    fn default() -> Self {
        Self { stacked: false, first: 500 }
    }
}

impl VsrAppState {
    /// Resolve by stable IDs, without selecting a tab during the drag. Moving a
    /// visible editor across the divider swaps the pair. A hidden tab replaces
    /// only its destination, leaving the displaced tab open in the strip.
    pub(crate) fn tab_drop_peer(&self, id: u64, right: bool) -> Option<u64> {
        let editor = |tab: &super::EditorTab| matches!(tab.content, TabContent::Editor(_));
        let index = self.tabs.iter().position(|tab| tab.id == id && editor(tab))?;
        let active = self.active_tab?;
        let peer = if let Some(pair) = self.split_tabs() {
            let other = pair[usize::from(!right)];
            if other == id {
                pair[usize::from(right)]
            } else {
                other
            }
        } else if active != id {
            active
        } else {
            // Prefer a nearby editor. A lone document gets two views of the
            // same tab, just like Split Editor Right.
            self.tabs[..index]
                .iter()
                .rev()
                .chain(&self.tabs[index + 1..])
                .find(|tab| editor(tab))
                .map_or(id, |tab| tab.id)
        };
        self.tabs.iter().any(|tab| tab.id == peer && editor(tab)).then_some(peer)
    }

    pub(crate) fn place_tab(&mut self, id: u64, right: bool) {
        let Some(peer) = self.tab_drop_peer(id, right) else { return };
        self.select_tab(id);
        self.show_peer(peer, right);
    }

    /// Keep a specific document opposite the newly selected editor, even
    /// when a second group was already showing a different tab.
    pub(crate) fn show_peer(&mut self, peer: u64, right: bool) {
        self.group_maximized = false;
        self.find_bar.open = false;
        self.find_bar.request_focus = false;
        self.secondary_tab = Some(peer);
        self.right_pane_active = right;
        self.split_editor = true;
        self.request_repaint();
    }

    pub(crate) fn toggle_split(&mut self) {
        if self.split_editor {
            self.join_editors();
        } else if let Some(id) = self.active_tab {
            self.secondary_tab = Some(id);
            self.right_pane_active = false;
            self.split_editor = true;
        }
    }

    /// An explicit split targets subsequent opens at the new group. At the
    /// two-group limit only rotate the pair, preserving both tabs and focus.
    pub(crate) fn split_towards(&mut self, stacked: bool) {
        if !self.split_editor {
            self.focus_group(true);
        }
        if self.split_editor {
            self.dragged_tab_id = None;
            self.group_maximized = false;
            self.split_layout.stacked = stacked;
            self.request_repaint();
        }
    }

    /// With two groups there is exactly one neighbour, regardless of tab IDs.
    pub(crate) fn group_move_command(&self) -> &'static str {
        match (self.split_layout.stacked, self.right_pane_active) {
            (false, false) => group::RIGHT,
            (false, true) => group::LEFT,
            (true, false) => group::DOWN,
            (true, true) => group::UP,
        }
    }

    pub(crate) fn arrange_groups(&mut self, id: &str) {
        if self.split_tabs().is_none() {
            return;
        }
        match id {
            group::MAXIMIZE => self.group_maximized = !self.group_maximized,
            group::RESET | group::EXPAND | group::TOGGLE_SIZES => {
                // Use the same limits as dragging the divider. Rendering also
                // enforces a minimum number of pixels for the smaller pane.
                let expanded = if self.right_pane_active { 100 } else { 900 };
                let reset = id == group::RESET
                    || (id == group::TOGGLE_SIZES && self.split_layout.first == expanded);
                self.split_layout.first = if reset { 500 } else { expanded };
                self.group_maximized = false;
            }
            id if id == self.group_move_command() => {
                // Move the size with the group. Keeping both tab IDs in their
                // roles avoids a focus change and preserves editor history.
                self.right_pane_active = !self.right_pane_active;
                self.split_layout.first = 1000 - self.split_layout.first;
            }
            _ => return,
        }
        self.mru.cancel();
        self.dragged_tab_id = None;
        self.request_repaint();
    }

    pub(crate) fn join_editors(&mut self) {
        self.mru.cancel();
        self.dragged_tab_id = None;
        self.split_layout = Layout::default();
        self.group_maximized = false;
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

    /// Return both groups in layout order, including a temporarily hidden peer.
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
            if let Some(previous) = self.active_tab_ref().map(|tab| tab.id) {
                self.navigation.left_tab(previous);
            }
        }
        self.activate_tab(id);
    }

    // History replay still uses the normal split and Ctrl+Tab focus rules.
    pub(super) fn activate_tab(&mut self, id: u64) {
        if self.active_tab != Some(id) {
            self.mru.visit(id);
            self.markers = Default::default();
            if self.split_editor && self.secondary_tab == Some(id) {
                self.secondary_tab = self.active_tab;
                self.right_pane_active = !self.right_pane_active;
            }
            self.invalidate_snippet_session();
            self.completion_popup = Default::default();
            self.hover_popup = None;
            self.signature_help = None;
            self.lsp_host.clear_inlay_hints();
            self.definition_picker = None;
            self.lens_picker = None;
            self.workspace_symbols = None;
            self.reveal_target = None;
            self.active_tab = Some(id);
        }
        self.editor_focused = self.active_doc().is_some();
        self.terminal_focused = false;
        self.debug_console_focused = false;
    }
}
