//! Plain completion items. Rank validated edits on a rope snapshot in the
//! worker. Recheck the live document before showing and applying any result.
use super::{journal_to_wire, path_to_file_uri, AsyncMessage, LspSession, TabContent, VsrAppState};
use std::path::Path;
use vsr_core::{DocumentId, Position};
use vsr_editor::{
    cursor::is_word_char, normalize_line_endings, Cursor, EditGroup, EditOp, EditorDocument,
    TextBuffer,
};
use vsr_lsp::{LspCompletionEdit, LspCompletionItem, LspStatus, TextDocumentSyncKind};

#[derive(Debug, Clone)]
pub(crate) struct Source {
    pub(crate) request_id: u64,
    session: LspSession,
    document: DocumentId,
    version: u64,
    cursors: Vec<Cursor>,
    position: Position,
}

fn prefix(doc: &EditorDocument) -> String {
    let [cursor] = doc.cursors.as_slice() else { return String::new() };
    if cursor.anchor != cursor.head {
        return String::new();
    }
    let mut start = cursor.head;
    while start > 0 && doc.buffer.char_at(start - 1).is_some_and(is_word_char) {
        if cursor.head - start == 256 {
            return String::new();
        }
        start -= 1;
    }
    doc.buffer.slice_chars(start, cursor.head)
}

// Both ends of the server's edit must be representable, even if the
// user will only take the shorter variant. Do not clamp a UTF-16 position.
fn span(
    edit: &LspCompletionEdit,
    buffer: &TextBuffer,
    cursor: Cursor,
    replace_suffix: bool,
) -> Option<(usize, usize)> {
    let (insert, replace) = match edit {
        LspCompletionEdit::Text { range, .. } => (range, range),
        LspCompletionEdit::InsertReplace { insert, replace, .. } => (insert, replace),
    };
    if insert.start != replace.start
        || insert.start.line != insert.end.line
        || insert.start.line != replace.end.line
    {
        return None;
    }
    let start = buffer.lsp_to_char(insert.start.into())?;
    let short = buffer.lsp_to_char(insert.end.into())?;
    let long = buffer.lsp_to_char(replace.end.into())?;
    if !(start <= cursor.head && cursor.head <= short && short <= long)
        || long - start > 16 * 1024
        // Unicode separators such as U+2028 split editor rows but not LSP
        // lines. Do not remove another row unless the user selected it.
        || (cursor.is_collapsed() && buffer.char_to_line(start) != buffer.char_to_line(long))
        || (!cursor.is_collapsed() && (cursor.range() != (start, short) || short != long))
    {
        return None;
    }
    Some((start, if replace_suffix { long } else { short }))
}

fn rank(
    items: Vec<LspCompletionItem>,
    typed: &str,
    buffer: &TextBuffer,
    cursor: Option<Cursor>,
) -> Vec<LspCompletionItem> {
    let mut ranked: Vec<_> = items
        .into_iter()
        .filter_map(|item| {
            let filter = item.filter_text.as_deref().filter(|s| !s.is_empty());
            let matched = if let Some(edit) = &item.text_edit {
                let caret = cursor?;
                let (start, _) = span(edit, buffer, caret, false)?;
                // A zero-width edit inserts at the caret. Never guess a word
                // there or remove an unrelated prefix on the server's behalf.
                let candidate = filter.unwrap_or(&item.label);
                caret.head - start <= candidate.len()
                    && candidate.starts_with(&buffer.slice_chars(start, caret.head))
            } else {
                filter.unwrap_or_else(|| item.insertion()).starts_with(typed)
            };
            Some((!matched, item))
        })
        .collect();
    fn key(item: &LspCompletionItem) -> &str {
        item.sort_text.as_deref().filter(|s| !s.is_empty()).unwrap_or(&item.label)
    }
    ranked.sort_by(|(a, x), (b, y)| a.cmp(b).then_with(|| key(x).cmp(key(y))));
    ranked.into_iter().take(40).map(|(_, item)| item).collect()
}

fn accept(doc: &mut EditorDocument, item: &LspCompletionItem, replace_suffix: bool) -> bool {
    if let Some(edit) = &item.text_edit {
        let [cursor] = doc.cursors.as_slice() else { return false };
        let Some((start, end)) = span(edit, &doc.buffer, *cursor, replace_suffix) else {
            return false;
        };
        let replacement = normalize_line_endings(edit.new_text(), doc.line_ending());
        let after = Cursor::collapsed(start + replacement.chars().count());
        let op = EditOp::new(start, doc.buffer.slice_chars(start, end), replacement);
        doc.apply_ops(vec![op], vec![after], EditGroup::Atomic);
    } else {
        let typed = prefix(doc);
        let insert = item.insertion();
        let suffix = insert.strip_prefix(&typed).unwrap_or(insert);
        if suffix.len().saturating_mul(doc.cursors.len()) > 1024 * 1024 {
            return false;
        }
        let text = normalize_line_endings(suffix, doc.line_ending());
        doc.paste_text(&text);
    }
    true
}

impl VsrAppState {
    pub(crate) fn request_completion(&mut self) {
        self.completion_popup = Default::default();
        let Some(id) = self.active_tab else { return };
        let Some(TabContent::Editor(doc)) =
            self.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.content)
        else {
            return;
        };
        let Some(path) = doc.path.clone() else { return };
        let Some(position) = doc.buffer.char_to_lsp(doc.primary_cursor().head) else { return };
        self.lsp_host.ensure_for(&path, doc.language);
        let Some(client) = self.lsp_host.document_client(&path, doc.language) else { return };
        let Some(session) = self.lsp_host.document_session(&path, doc.language) else { return };
        if client.status() != LspStatus::Ready || client.sync_kind() == TextDocumentSyncKind::None {
            return;
        }
        if doc.has_journal() {
            let edits = journal_to_wire(doc.take_journal());
            self.lsp_host.did_change_lazy(
                &path,
                doc.language,
                Self::wire_version(doc.version),
                edits,
                || doc.buffer.text(),
            );
        }
        let request_id = self.lsp_host.allocate_request_id();
        self.completion_popup.path = Some(path.clone());
        self.completion_popup.source = Some(Source {
            request_id,
            session: session.clone(),
            document: doc.id,
            version: doc.version,
            cursors: doc.cursors.clone(),
            position,
        });
        let typed = prefix(doc);
        let cursor = match doc.cursors.as_slice() {
            [cursor] => Some(*cursor),
            _ => None,
        };
        let snapshot = doc.buffer.clone();
        let uri = path_to_file_uri(&path);
        self.lsp_host.after_notifications(async move {
            if session.token.strong_count() == 0 {
                return None;
            }
            let items = client.completion(&uri, position).await.unwrap_or_default();
            let items = rank(items, &typed, &snapshot, cursor);
            Some(AsyncMessage::LspCompletionReady { session, request_id, path, items })
        });
    }

    pub(crate) fn completion_current(&self) -> bool {
        let Some(source) = &self.completion_popup.source else {
            // A pathless, local suggestion has no server edit or wire range.
            return self.completion_popup.path.is_none();
        };
        let Some(path) = &self.completion_popup.path else { return false };
        self.active_doc().is_some_and(|doc| {
            doc.path.as_ref() == Some(path)
                && doc.id == source.document
                && doc.language == source.session.language
                && doc.version == source.version
                && doc.cursors == source.cursors
                && doc.buffer.char_to_lsp(doc.primary_cursor().head) == Some(source.position)
        }) && self.lsp_host.definition_current(&source.session, path)
    }

    pub(crate) fn receive_completion(
        &mut self,
        request_id: u64,
        path: &Path,
        items: Vec<LspCompletionItem>,
    ) {
        if self.completion_popup.source.as_ref().is_none_or(|s| s.request_id != request_id)
            || self.completion_popup.path.as_deref() != Some(path)
            || self.completion_popup.open
        {
            return;
        }
        if !self.completion_current() || items.is_empty() {
            self.completion_popup = Default::default();
            return;
        }
        self.completion_popup.items = items;
        self.completion_popup.open = true;
    }

    pub(crate) fn accept_completion(&mut self, index: usize, replace_suffix: bool) -> bool {
        let current = self.completion_current();
        let popup = std::mem::take(&mut self.completion_popup);
        let Some(item) = popup.items.get(index) else { return false };
        if !current || !popup.open || (popup.source.is_none() && item.text_edit.is_some()) {
            return false;
        }
        let Some(doc) = self.active_doc_mut() else { return false };
        if !accept(doc, item, replace_suffix) {
            return false;
        }
        self.invalidate_snippet_session();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vsr_core::LanguageId;

    fn item(value: serde_json::Value) -> LspCompletionItem {
        LspCompletionItem::list_from_json(&json!([value])).remove(0)
    }

    #[test]
    fn prefix_and_server_order_precede_the_popup_limit() {
        let mut values = vec![serde_json::json!({"label":"other"}); 48];
        values.push(serde_json::json!({"label":"привет", "sortText":"2"}));
        values.push(serde_json::json!({"label":"function", "insertText":"пример", "sortText":"1"}));
        let items = LspCompletionItem::list_from_json(&values.into());
        let items = rank(items, "при", &TextBuffer::new(), None);
        assert_eq!(items.len(), 40);
        assert_eq!(items[0].label, "function");
        assert_eq!(items[1].label, "привет");
    }

    #[test]
    fn completion_preserves_unicode_prefix_undo_and_selected_text_rules() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, "obj.при");
        doc.cursors = vec![Cursor::collapsed(7)];
        assert!(accept(&mut doc, &item(json!({"label":"пример"})), false));
        assert_eq!(doc.buffer.text(), "obj.пример");
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), "obj.при");
        doc.cursors = vec![Cursor::selection(4, 7)];
        assert!(accept(&mut doc, &item(json!({"label":"привет"})), false));
        assert_eq!(doc.buffer.text(), "obj.привет");
    }

    fn range(start: usize, end: usize) -> serde_json::Value {
        json!({"start":{"line":0,"character":start},"end":{"line":0,"character":end}})
    }

    #[test]
    fn completion_long_edits_still_require_a_matching_prefix_to_rank_first() {
        let text = "x".repeat(300);
        let doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, &text);
        let items = LspCompletionItem::list_from_json(&json!([
            {"label":"unrelated", "sortText":"a", "textEdit":{"range":range(0,300),"newText":"a"}},
            {"label":"local", "sortText":"b", "filterText":"xx", "textEdit":{"range":range(299,300),"newText":"b"}},
            {"label":"full", "sortText":"c", "filterText":text, "textEdit":{"range":range(0,300),"newText":"c"}}
        ]));
        let items = rank(items, "", &doc.buffer, Some(Cursor::collapsed(300)));
        assert_eq!(
            items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            ["local", "full", "unrelated"]
        );
    }

    #[test]
    fn completion_does_not_replace_another_editor_row_within_one_lsp_line() {
        let text = "keep\u{2028}pri\u{2029}tail";
        let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, text);
        doc.cursors = vec![Cursor::collapsed(8)];
        assert_eq!(doc.buffer.char_to_lsp(8), Some(Position::new(0, 8)));
        let items = LspCompletionItem::list_from_json(&json!([
            {"label":"left","textEdit":{"range":range(0,8),"newText":"bad"}},
            {"label":"right","textEdit":{"insert":range(5,8),"replace":range(5,13),"newText":"bad"}}
        ]));
        for item in &items {
            assert!(!accept(&mut doc, item, false));
            assert!(!accept(&mut doc, item, true));
        }
        assert!(rank(items, "pri", &doc.buffer, Some(doc.primary_cursor())).is_empty());
        assert!(!doc.has_journal());
        let valid =
            item(json!({"label":"print","textEdit":{"range":range(5,8),"newText":"print"}}));
        assert!(accept(&mut doc, &valid, false));
        assert_eq!(doc.buffer.text(), "keep\u{2028}print\u{2029}tail");
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), text);
    }

    #[test]
    fn completion_plain_fallback_uses_filter_text_and_is_a_literal_undo_step() {
        let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, "o");
        doc.cursors = vec![Cursor::collapsed(1)];
        doc.insert_text("k");
        let items = LspCompletionItem::list_from_json(&json!([
            {"label":"ok","filterText":"not","sortText":"a"},
            {"label":"call","filterText":"okay","insertText":"ok(","sortText":"z"}
        ]));
        let items = rank(items, "ok", &doc.buffer, None);
        assert_eq!(items[0].label, "call");
        assert!(accept(&mut doc, &items[0], false));
        assert_eq!(doc.buffer.text(), "ok(");
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), "ok");
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), "o");
    }

    #[test]
    fn completion_insert_and_replace_must_both_be_valid_at_the_request_position() {
        let text = "😀abc😀\r\nend";
        let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, text);
        doc.cursors = vec![Cursor::collapsed(3)]; // UTF-16 column four
        let proposals = [
            json!({"range":range(1,4)}), // split surrogate
            json!({"range":range(2,3)}), // before
            json!({"range":range(5,7)}), // after
            json!({"range":range(5,2)}), // reversed
            json!({"range":range(2,8)}), // inside CRLF
            json!({"range":{"start":{"line":0,"character":2},"end":{"line":1,"character":1}}}),
            json!({"range":{"start":{"line":1,"character":0},"end":{"line":1,"character":2}}}),
            json!({"insert":range(2,4),"replace":range(3,5)}),
            json!({"insert":range(2,5),"replace":range(2,4)}),
            json!({"insert":range(2,4),"replace":range(2,6)}), // split trailing emoji
            json!({"insert":range(2,3),"replace":range(2,7)}), // insert misses caret
        ];
        let mut bad = Vec::new();
        for mut edit in proposals {
            edit["newText"] = json!("oops");
            let candidate = item(json!({"label":"never", "textEdit":edit}));
            assert!(!accept(&mut doc, &candidate, false));
            assert!(!accept(&mut doc, &candidate, true));
            bad.push(candidate);
        }
        assert!(rank(bad, "ab", &doc.buffer, Some(doc.primary_cursor())).is_empty());
        assert_eq!(doc.buffer.text(), text);
        assert!(!doc.has_journal());
        assert!(!doc.undo());
    }

    #[test]
    fn completion_exact_selection_round_trips_one_multiline_edit_and_cursor() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, "😀abc\r\nend");
        let candidate = item(json!({"label":"never","insertText":"ignored",
            "textEdit":{"range":range(2,5),"newText":"ok\n🌱"}}));
        doc.cursors = vec![Cursor::selection(2, 4)];
        assert!(!accept(&mut doc, &candidate, false));
        doc.cursors = vec![Cursor::collapsed(1), Cursor::collapsed(2)];
        assert!(!accept(&mut doc, &candidate, false));
        doc.cursors = vec![Cursor::selection(4, 1)];
        assert!(accept(&mut doc, &candidate, false));
        assert_eq!(doc.buffer.text(), "😀ok\r\n🌱\r\nend");
        assert_eq!(doc.primary_cursor(), Cursor::collapsed(6));
        let entry = doc.take_journal();
        assert_eq!(entry.len(), 1);
        assert_eq!(entry[0].start_pos_utf16, Position::new(0, 2));
        assert_eq!(entry[0].end_pos_utf16, Position::new(0, 5));
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), "😀abc\r\nend");
        assert_eq!(doc.primary_cursor(), Cursor::selection(4, 1));
    }
}
