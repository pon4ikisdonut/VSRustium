//! Window-local navigation. Tab visits follow the live editor through Save As.
//! Only explicit jumps within a document capture revision-bound positions.

use std::collections::VecDeque;

use vsr_core::{DocumentId, Position};
use vsr_editor::Cursor;

use super::{TabContent, VsrAppState};

pub(crate) const BACK: &str = "workbench.action.navigateBack";
pub(crate) const FORWARD: &str = "workbench.action.navigateForward";
const LIMIT: usize = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Point {
    tab: u64,
    location: Option<(DocumentId, u64, Cursor)>,
}

impl Point {
    fn current(state: &VsrAppState, include_position: bool) -> Option<Self> {
        let tab = state.active_tab_ref()?;
        let mut point = Self { tab: tab.id, location: None };
        if include_position {
            if let TabContent::Editor(doc) = &tab.content {
                if let [cursor] = doc.cursors.as_slice() {
                    point.location = Some((doc.id, doc.version, *cursor));
                }
            }
        }
        Some(point)
    }

    fn available(self, state: &VsrAppState) -> bool {
        let same_tab = state.active_tab == Some(self.tab);
        if same_tab && self.location.is_none() {
            return false;
        }
        let Some(tab) = state.tabs.iter().find(|t| t.id == self.tab) else { return false };
        let Some((id, version, cursor)) = self.location else { return true };
        let TabContent::Editor(doc) = &tab.content else { return false };
        let [current] = doc.cursors.as_slice() else { return false };
        doc.id == id
            && doc.version == version
            && cursor.end() <= doc.buffer.len_chars()
            && (!same_tab || (cursor.anchor, cursor.head) != (current.anchor, current.head))
    }
}

#[derive(Default)]
pub(crate) struct History {
    back: VecDeque<Point>,
    forward: VecDeque<Point>,
}

fn push(stack: &mut VecDeque<Point>, point: Point) {
    if stack.back() != Some(&point) {
        if stack.len() == LIMIT {
            stack.pop_front();
        }
        stack.push_back(point);
    }
}

impl History {
    pub(super) fn left_tab(&mut self, tab: u64) {
        push(&mut self.back, Point { tab, location: None });
        self.forward.clear();
    }

    pub(super) fn closed(&mut self, tab: u64) {
        self.back.retain(|p| p.tab != tab);
        self.forward.retain(|p| p.tab != tab);
    }
}

impl VsrAppState {
    pub(crate) fn jump_to(&mut self, origin: Option<u64>, pos: Position) {
        let Some(tab) = self.active_tab else { return };
        // A cross-file jump already recorded the departing tab in select_tab.
        // Do not add a stop at the old caret in the destination.
        if origin == Some(tab) {
            let Some(doc) = self.active_doc() else { return };
            let cursor = doc.primary_cursor();
            if !cursor.is_collapsed() || cursor.head != doc.buffer.pos_to_char(pos) {
                if let Some(point) = Point::current(self, true).filter(|p| p.location.is_some()) {
                    push(&mut self.navigation.back, point);
                }
                self.navigation.forward.clear();
            }
        }
        self.activate_tab(tab);
        self.navigate_to(pos);
    }

    fn destination(&self, command: &str) -> Option<usize> {
        let stack = match command {
            BACK => &self.navigation.back,
            FORWARD => &self.navigation.forward,
            _ => return None,
        };
        stack.iter().rposition(|point| point.available(self))
    }

    pub(crate) fn can_navigate(&self, command: &str) -> bool {
        self.destination(command).is_some()
    }

    pub(crate) fn navigate_history(&mut self, command: &str, ctx: &egui::Context) {
        let Some(index) = self.destination(command) else { return };
        let stack =
            if command == BACK { &mut self.navigation.back } else { &mut self.navigation.forward };
        let target = stack[index];
        stack.truncate(index);
        if let Some(current) = Point::current(self, target.location.is_some()) {
            let reverse = if command == BACK {
                &mut self.navigation.forward
            } else {
                &mut self.navigation.back
            };
            push(reverse, current);
        }
        ctx.memory_mut(|m| m.stop_text_input());
        self.find_bar.open = false;
        self.find_bar.request_focus = false;
        self.activate_tab(target.tab);
        if let Some((_, _, cursor)) = target.location {
            if let Some(doc) = self.active_doc() {
                let pos = doc.buffer.char_to_pos(cursor.head);
                self.navigate_to(pos);
                if let Some(doc) = self.active_doc_mut() {
                    doc.cursors[0] = cursor;
                }
            }
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Context;
    use std::path::Path;

    fn setup(root: &Path) -> anyhow::Result<VsrAppState> {
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)
    }

    #[test]
    fn same_tab_positions_survive_save_as_but_expire_on_edit_even_after_undo() -> anyhow::Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let mut state = setup(tmp.path())?;
        let ctx = Context::default();
        let id = state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("first\nsecond\nthird");
        let original = state.active_doc().unwrap().primary_cursor();
        state.jump_to(Some(id), Position::new(1, 2));
        assert!(state.save_tab_as(id, tmp.path().join("saved.txt")));
        state.navigate_history(BACK, &ctx);
        assert_eq!(state.active_doc().unwrap().primary_cursor(), original);
        state.navigate_history(FORWARD, &ctx);
        assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(1, 2));
        let doc = state.active_doc_mut().unwrap();
        doc.insert_text("draft");
        assert!(doc.undo());
        assert!(!doc.is_dirty());
        assert!(!state.can_navigate(BACK));
        state.navigate_history(BACK, &ctx);
        assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(1, 2));
        assert!(state.active_doc_mut().unwrap().redo());
        Ok(())
    }

    #[test]
    fn cross_file_jump_has_no_extra_stop_and_closed_files_never_reopen() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut state = setup(tmp.path())?;
        let ctx = Context::default();
        let path = tmp.path().join("target.txt");
        std::fs::write(&path, "first\nsecond\nthird")?;
        let target = state.open_file(&path).unwrap();
        let from = state.new_untitled_tab();
        state.open_file_at(&path, 3, 4);
        assert_eq!(state.active_tab, Some(target));
        state.navigate_history(BACK, &ctx);
        assert_eq!(state.active_tab, Some(from));
        state.navigate_history(FORWARD, &ctx);
        assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(2, 3));
        state.open_file_at(&path, 1, 1);
        state.navigate_history(BACK, &ctx);
        assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(2, 3));
        state.close_tab(target);
        state.navigate_history(FORWARD, &ctx);
        state.navigate_history(BACK, &ctx);
        assert_eq!(state.active_tab, Some(from));
        assert_eq!(state.tabs.len(), 1);
        Ok(())
    }

    #[test]
    fn explicit_jumps_bound_the_stack_and_new_workspace_resets_it() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut state = setup(tmp.path())?;
        let ctx = Context::default();
        let id = state.new_untitled_tab();
        let doc = state.active_doc_mut().unwrap();
        doc.insert_text(&"x\n".repeat(LIMIT + 10));
        doc.set_cursor_position(Position::new(0, 0));
        assert!(!state.can_navigate(BACK));
        for i in 1..=LIMIT + 5 {
            state.jump_to(Some(id), Position::new(i, 0));
        }
        assert_eq!(state.navigation.back.len(), LIMIT);
        state.navigate_history(BACK, &ctx);
        assert!(state.can_navigate(FORWARD));
        state.jump_to(Some(id), Position::new(1, 0));
        assert!(!state.can_navigate(FORWARD));
        assert!(state.can_navigate(BACK));
        let workspace = tmp.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        assert!(state.try_open_folder(&workspace));
        assert!(!state.can_navigate(BACK) && !state.can_navigate(FORWARD));
        Ok(())
    }
}
