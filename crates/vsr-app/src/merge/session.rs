use super::{
    compare::{Comparison, Pair},
    source::{Hunk, Lines, Side, Source},
};
use crate::state::VsrAppState;
use std::{collections::BTreeMap, path::PathBuf};
use vsr_core::DocumentId;
use vsr_editor::{normalize_line_endings, Cursor, EditGroup, EditOp, EditorDocument, LineEnding};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pick {
    Current,
    Incoming,
    Both,
    Reversed,
    Base,
    Neither,
}

impl Pick {
    pub fn current(self) -> bool {
        matches!(self, Self::Current | Self::Both | Self::Reversed)
    }

    pub fn incoming(self) -> bool {
        matches!(self, Self::Incoming | Self::Both | Self::Reversed)
    }

    pub fn toggle(self, current: bool, incoming: bool) -> Self {
        match (current, incoming) {
            (false, false) => Self::Neither,
            (true, false) => Self::Current,
            (false, true) => Self::Incoming,
            (true, true) if self == Self::Incoming => Self::Reversed,
            (true, true) => Self::Both,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Current => "Current",
            Self::Incoming => "Incoming",
            Self::Both => "Current → Incoming",
            Self::Reversed => "Incoming → Current",
            Self::Base => "Base",
            Self::Neither => "Remove both",
        }
    }

    fn parts(self, source: &Source, hunk: Hunk) -> (&str, &str) {
        let side = |s| source.slice(hunk.lines(s));
        let current = side(Side::Current);
        let incoming = side(Side::Incoming);
        match self {
            Self::Current => (current, ""),
            Self::Incoming => (incoming, ""),
            Self::Both => (current, incoming),
            Self::Reversed => (incoming, current),
            Self::Base => (side(Side::Base), ""),
            Self::Neither => ("", ""),
        }
    }
}

pub(super) struct Draft {
    pub pick: Pick,
    pub result: String,
    pub manual: bool,
    pub invalid: bool,
    pub large: Option<Lines>,
}

impl Draft {
    fn new(pick: Pick, source: &Source, hunk: Hunk) -> Self {
        let (left, right) = pick.parts(source, hunk);
        let mut result = String::with_capacity(left.len() + right.len());
        result.push_str(left);
        result.push_str(right);
        let large = Self::preview(&result);
        Self { pick, result, manual: false, invalid: false, large }
    }

    fn preview(result: &str) -> Option<Lines> {
        // egui's multiline editor lays out the entire string. Very large
        // results still support all choices and apply in full.
        (result.len() > 128 * 1024 || result.lines().take(2049).count() > 2048)
            .then(|| Lines::index(result, 0))
    }

    pub fn edited(&mut self, source: &Source, hunk: Hunk) {
        let (a, b) = self.pick.parts(source, hunk);
        self.manual = self.result.strip_prefix(a) != Some(b);
        self.invalid = self.result.contains('\0') || source.has_marker(&self.result);
        self.large = Self::preview(&self.result);
    }

    pub fn dirty(&self) -> bool {
        self.manual || self.pick != Pick::Current
    }

    fn replacement(&mut self, source: &Source, hunk: Hunk) -> String {
        if !self.manual {
            // Move unedited choices directly into the document's undo record.
            return std::mem::take(&mut self.result);
        }
        let eol = if source.slice(hunk.head..hunk.head + 1).ends_with("\r\n") {
            LineEnding::Crlf
        } else {
            LineEnding::Lf
        };
        let mut replacement = normalize_line_endings(&self.result, eol);
        if source.slice(hunk.tail..hunk.tail + 1).ends_with('\n')
            && !replacement.is_empty()
            && !replacement.ends_with('\n')
        {
            replacement.push_str(eol.as_str());
        }
        replacement
    }
}

struct Target {
    tab: u64,
    id: DocumentId,
    path: Option<PathBuf>,
    version: u64,
    revision: u64,
}

impl Target {
    fn capture(tab: u64, doc: &EditorDocument) -> Self {
        Self {
            tab,
            id: doc.id,
            path: doc.path.clone(),
            version: doc.version,
            revision: doc.history.current_revision(),
        }
    }
}

struct Resolution {
    index: usize,
    revision: u64,
    pick: Pick,
    manual: Option<Draft>,
    index_base: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Confirm {
    Close,
    Quit,
    Reload,
    Reset,
}

pub(super) struct Session {
    target: Target,
    pub name: String,
    pub source: Source,
    pub index: usize,
    // Only the current conflict and unfinished drafts are resident.
    pub drafts: BTreeMap<usize, Draft>,
    pub comparison: Comparison,
    pub lookup: super::index::Lookup,
    pub completion: super::complete::Completion,
    undo: Vec<Resolution>,
    pub confirm: Option<Confirm>,
    pub reset_editor: bool,
    stale: bool,
}

impl Session {
    pub fn new(state: &VsrAppState) -> Option<Self> {
        let doc = state.active_doc()?;
        if doc.malformed_utf8_count != 0 {
            return None;
        }
        let text = doc.buffer.text();
        if text.contains('\0') {
            return None;
        }
        let source = Source::new(text);
        let line = doc.cursor_position().line;
        let index = source.hunks.iter().position(|h| h.tail >= line).unwrap_or(0);
        let mut session = Self {
            target: Target::capture(state.active_tab?, doc),
            name: crate::ui::review::text(&doc.display_name()).into_owned(),
            source,
            index,
            drafts: BTreeMap::new(),
            comparison: Comparison::default(),
            lookup: super::index::Lookup::default(),
            completion: super::complete::Completion::new(state),
            undo: Vec::new(),
            confirm: None,
            reset_editor: true,
            stale: false,
        };
        session.load(Pick::Current);
        Some(session)
    }

    pub fn view_key(&self) -> (u64, DocumentId, u64, usize) {
        (self.target.tab, self.target.id, self.target.version, self.index)
    }

    pub fn current(&self, state: &VsrAppState) -> bool {
        !self.stale
            && state.active_tab == Some(self.target.tab)
            && state.active_doc().is_some_and(|doc| {
                doc.malformed_utf8_count == 0
                    && self.target.id == doc.id
                    && self.target.path == doc.path
                    && self.target.version == doc.version
                    && self.target.revision == doc.history.current_revision()
            })
    }

    // Compare all original bytes at mutation time, even if a caller replaced
    // the buffer without updating the editor's version or history.
    pub(super) fn verify(&mut self, state: &VsrAppState) -> bool {
        if !self.current(state) || self.source.problem.is_some() {
            return false;
        }
        let mut rest = self.source.original();
        for chunk in state.active_doc().unwrap().buffer.rope().chunks() {
            let Some(next) = rest.strip_prefix(chunk) else {
                self.stale = true;
                return false;
            };
            rest = next;
        }
        self.stale = !rest.is_empty();
        !self.stale
    }

    fn load(&mut self, initial: Pick) {
        self.reset_editor = true;
        self.index = self.index.min(self.source.hunks.len().saturating_sub(1));
        if let Some(&hunk) = self.source.hunks.get(self.index) {
            self.drafts
                .entry(self.index)
                .or_insert_with(|| Draft::new(initial, &self.source, hunk));
            self.comparison = Comparison::new(&self.source, self.index, Pair::Both);
        } else {
            self.comparison = Comparison::default();
        }
    }

    pub fn dirty(&self) -> usize {
        self.drafts.len() - usize::from(self.drafts.get(&self.index).is_some_and(|d| !d.dirty()))
    }

    pub fn navigate(&mut self, index: usize) {
        if index != self.index && index < self.source.hunks.len() {
            if !self.drafts[&self.index].dirty() {
                self.drafts.remove(&self.index);
            }
            self.index = index;
            self.load(Pick::Current);
        }
    }

    pub fn choose(&mut self, pick: Pick) {
        let hunk = self.source.hunks[self.index];
        if pick == Pick::Base && hunk.base.is_none() {
            return;
        }
        self.drafts.insert(self.index, Draft::new(pick, &self.source, hunk));
        self.reset_editor = true;
    }

    pub fn apply(&mut self, state: &mut VsrAppState) -> bool {
        let Some(&hunk) = self.source.hunks.get(self.index) else { return false };
        if !self.verify(state) {
            return false;
        }
        let draft = self.drafts.get_mut(&self.index).unwrap();
        if draft.invalid || draft.result.contains('\0') || self.source.has_marker(&draft.result) {
            return false;
        }
        let original = self.source.slice(hunk.head..hunk.tail + 1);
        let replacement = draft.replacement(&self.source, hunk);
        let doc = state.active_doc_mut().unwrap();
        let start = doc.buffer.byte_to_char(self.source.start(hunk));
        doc.apply_ops(
            vec![EditOp::new(start, original.to_owned(), replacement)],
            vec![Cursor::collapsed(start)],
            EditGroup::Command,
        );
        let draft = self.drafts.remove(&self.index).unwrap();
        self.undo.push(Resolution {
            index: self.index,
            revision: doc.history.current_revision(),
            pick: draft.pick,
            manual: draft.manual.then_some(draft),
            index_base: self.lookup.remove(self.index),
        });
        let later = self.drafts.split_off(&self.index);
        self.drafts.extend(later.into_iter().map(|(index, draft)| (index - 1, draft)));
        self.rebuild(doc, Pick::Current);
        state.invalidate_snippet_session();
        true
    }

    pub fn can_undo(&self) -> bool {
        self.undo.last().is_some_and(|step| step.revision == self.target.revision)
    }

    pub fn undo(&mut self, state: &mut VsrAppState) -> bool {
        if !self.can_undo() || !self.verify(state) {
            return false;
        }
        let doc = state.active_doc_mut().unwrap();
        if !doc.undo() {
            return false;
        }
        let step = self.undo.pop().unwrap();
        if self.drafts.get(&self.index).is_some_and(|d| !d.dirty()) {
            self.drafts.remove(&self.index);
        }
        self.index = step.index;
        let later = self.drafts.split_off(&self.index);
        self.drafts.extend(later.into_iter().map(|(index, draft)| (index + 1, draft)));
        if let Some(draft) = step.manual {
            self.drafts.insert(self.index, draft);
        }
        self.lookup.restore(self.index, step.index_base);
        self.rebuild(doc, step.pick);
        state.invalidate_snippet_session();
        true
    }

    fn rebuild(&mut self, doc: &EditorDocument, initial: Pick) {
        self.target = Target::capture(self.target.tab, doc);
        // Keep the width even after removing the last hunk: a literal
        // seven-character underline can still be part of the resolution.
        self.source = Source::with_marker_size(doc.buffer.text(), self.source.marker_size);
        if !self.lookup.reattach(&mut self.source) {
            self.stale = true;
            return;
        }
        self.load(initial);
    }

    pub fn ready(&self) -> bool {
        self.can_undo()
            && self.source.hunks.is_empty()
            && self.source.problem.is_none()
            && self.target.path.is_some()
            && self.drafts.is_empty()
    }

    pub fn finish(&mut self, state: &mut VsrAppState) -> bool {
        self.ready() && self.verify(state) && state.save_tab(self.target.tab)
    }
}
