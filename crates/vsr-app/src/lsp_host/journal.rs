//! Convert the drained document journal into sequential LSP changes.
use vsr_editor::JournalEntry;
use vsr_lsp::{LspRange, LspTextEdit};

/// An empty vector tells did_change_lazy to send a full snapshot. If even
/// one boundary is unrepresentable, later entries depend on an edit the
/// server could not apply, so never send just a prefix or filter that edit.
pub(crate) fn journal_to_wire(entries: Vec<JournalEntry>) -> Vec<LspTextEdit> {
    if entries.iter().any(|entry| entry.requires_full_sync) {
        return Vec::new();
    }
    entries
        .into_iter()
        .map(|entry| {
            LspTextEdit::new(
                LspRange { start: entry.start_pos_utf16.into(), end: entry.end_pos_utf16.into() },
                entry.new_text,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp_host::should_use_incremental_sync;
    use vsr_core::{DocumentId, LanguageId, Position, Range};
    use vsr_editor::{Cursor, EditGroup, EditOp, EditorDocument};
    use vsr_lsp::TextDocumentSyncKind;

    fn edit(doc: &mut EditorDocument, op: EditOp) {
        doc.apply_ops(vec![op], vec![Cursor::collapsed(0)], EditGroup::Command);
    }

    #[test]
    fn journal_to_wire_preserves_sequential_utf16_ranges_and_moves_text() {
        let mut doc = EditorDocument::from_text(
            DocumentId::new(1),
            None,
            LanguageId::Rust,
            "α\u{2028}🦀z\r\n雪\u{85}x",
        );
        // Ropey treats both Unicode separators as breaks. LSP counts each
        // as a column, and both supplementary characters occupy two units.
        edit(&mut doc, EditOp::new(3, "z", "Ω🌠"));
        edit(&mut doc, EditOp::new(4, "🌠\r\n雪\u{85}", "B"));
        assert_eq!(doc.buffer.text(), "α\u{2028}🦀ΩBx");
        let entries = doc.take_journal();
        let original = entries[0].new_text.as_ptr();
        let edits = journal_to_wire(entries);
        assert!(should_use_incremental_sync(TextDocumentSyncKind::Incremental, &edits));
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[0].new_text.as_ptr(), original);
        let range =
            |a, b, c, d| LspRange::from(Range::new(Position::new(a, b), Position::new(c, d)));
        assert_eq!(edits[0], LspTextEdit::new(range(0, 4, 0, 5), "Ω🌠"));
        assert_eq!(edits[1], LspTextEdit::new(range(0, 5, 1, 2), "B"));
    }

    #[test]
    fn journal_to_wire_one_split_crlf_requires_a_snapshot_of_the_whole_batch() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, "a\r\nb");
        edit(&mut doc, EditOp::insert(4, "z"));
        edit(&mut doc, EditOp::insert(2, "x"));
        edit(&mut doc, EditOp::insert(0, "!"));
        assert_eq!(doc.buffer.text(), "!a\rx\nbz");
        let entries = doc.take_journal();
        assert_eq!(
            entries.iter().map(|e| e.requires_full_sync).collect::<Vec<_>>(),
            [false, true, false],
        );
        let edits = journal_to_wire(entries);
        assert!(edits.is_empty());
        assert!(!should_use_incremental_sync(TextDocumentSyncKind::Incremental, &edits));
    }
}
