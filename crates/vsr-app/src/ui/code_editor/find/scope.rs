//! The user's range precedes the first automatic Find result. A failed
//! validation stays scoped until the user explicitly leaves this mode.
use super::{Cursor, EditorDocument, FindBarState, NotificationLevel, Range, VsrAppState};
use vsr_core::DocumentId;
use vsr_editor::find::MAX_SELECTION_BYTES;

#[derive(Clone, Debug, Default)]
pub(crate) struct Selection {
    owner: Option<(DocumentId, u64)>,
    range: Range<usize>,
    reason: Option<&'static str>,
    pub(super) active: bool,
    pub(super) automatic: Option<Cursor>,
    pub(super) restart: Option<usize>,
}

pub(crate) fn open(state: &mut VsrAppState, id: &str) {
    let toggle = id == "toggleFindInSelection";
    if !state.find_bar.open {
        let Some(doc) = state.active_doc() else { return };
        let selection = Selection::capture(doc);
        if toggle {
            if let Some(reason) = selection.reason {
                state.toast(NotificationLevel::Info, reason);
                return;
            }
        }
        state.find_bar.selection = selection;
        state.find_bar.show_replace = false;
        state.find_bar.request_focus = true;
        state.find_bar.open = true;
    }
    if toggle {
        toggle_scope(&mut state.find_bar);
    } else {
        state.find_bar.show_replace = id == "editor.action.startFindReplaceAction";
        state.find_bar.request_focus = true;
    }
}

pub(super) fn toggle_scope(bar: &mut FindBarState) {
    let scope = &mut bar.selection;
    scope.active ^= true;
    scope.restart = scope.active.then_some(scope.range.start);
    bar.total_matches = 0;
    bar.current_match = 0;
    bar.error = None;
}

impl Selection {
    fn capture(doc: &EditorDocument) -> Self {
        let (start, end) = doc.primary_cursor().range();
        let mut scope = Self {
            owner: Some((doc.id, doc.version)),
            range: start..end,
            automatic: Some(doc.primary_cursor()),
            ..Self::default()
        };
        scope.reason = scope.validate(doc);
        scope
    }

    fn validate(&self, doc: &EditorDocument) -> Option<&'static str> {
        let r = &self.range;
        if doc.cursors.len() != 1 {
            Some("Use one selection.")
        } else if r.is_empty() || r.end > doc.buffer.len_chars() {
            Some("Select text first.")
        } else if doc.buffer.char_to_byte(r.end) - doc.buffer.char_to_byte(r.start)
            > MAX_SELECTION_BYTES
        {
            Some("Select at most 512 KiB.")
        } else if [r.start, r.end].into_iter().any(|at| {
            at > 0
                && doc.buffer.char_at(at - 1) == Some('\r')
                && doc.buffer.char_at(at) == Some('\n')
        }) {
            Some("Selection splits a CRLF.")
        } else {
            None
        }
    }

    pub(super) fn sync(&mut self, doc: &EditorDocument) {
        let changed = self.owner != Some((doc.id, doc.version));
        if self.active {
            if changed || doc.cursors.len() != 1 {
                self.reason = Some("Selection changed. Reopen Find.");
            }
        } else if changed || doc.cursors.len() != 1 || self.automatic != Some(doc.primary_cursor())
        {
            *self = Self::capture(doc);
        }
    }

    pub(super) fn range(&self) -> Option<Range<usize>> {
        self.active.then(|| self.range.clone())
    }

    pub(super) fn blocked(&self) -> bool {
        self.active && self.reason.is_some()
    }

    pub(super) fn label(&self, doc: &EditorDocument) -> String {
        if let Some(reason) = self.reason {
            return reason.into();
        }
        let first = doc.buffer.char_to_pos(self.range.start);
        let last = doc.buffer.char_to_pos(self.range.end);
        format!(
            "{}:{} – {}:{}",
            first.line + 1,
            first.character + 1,
            last.line + 1,
            last.character + 1
        )
    }

    pub(super) fn replaced(&mut self, doc: &EditorDocument, old_len: usize, empty_hit: bool) {
        // All planned edits are inside this range. Text following it is unchanged.
        self.range.end = doc.buffer.len_chars() - (old_len - self.range.end);
        self.owner = Some((doc.id, doc.version));
        self.reason = self.validate(doc);
        self.automatic = Some(doc.primary_cursor());
        self.restart = Some(doc.primary_cursor().head + usize::from(empty_hit));
    }
}
