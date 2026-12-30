//! Plain-text completions. Work in editor character offsets, not wire columns.
use vsr_editor::{cursor::is_word_char, EditorDocument};
use vsr_lsp::LspCompletionItem;

pub(crate) fn prefix(doc: &EditorDocument) -> String {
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

pub(super) fn rank(items: &mut Vec<LspCompletionItem>, typed: &str) {
    let order = |item: &LspCompletionItem| {
        !item.insert_text.as_deref().unwrap_or(&item.label).starts_with(typed)
    };
    items.sort_by(|a, b| {
        order(a).cmp(&order(b)).then_with(|| {
            a.sort_text.as_ref().unwrap_or(&a.label).cmp(b.sort_text.as_ref().unwrap_or(&b.label))
        })
    });
    items.truncate(40);
}

pub(crate) fn accept(doc: &mut EditorDocument, insert: &str) {
    let typed = prefix(doc);
    let suffix = insert.strip_prefix(&typed).unwrap_or(insert);
    if !suffix.is_empty() {
        doc.insert_text(suffix);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_core::{DocumentId, LanguageId};
    use vsr_editor::Cursor;

    #[test]
    fn prefix_and_server_order_precede_the_popup_limit() {
        let mut values = vec![serde_json::json!({"label":"other"}); 48];
        values.push(serde_json::json!({"label":"привет", "sortText":"2"}));
        values.push(serde_json::json!({"label":"function", "insertText":"пример", "sortText":"1"}));
        let mut items = LspCompletionItem::list_from_json(&values.into());
        rank(&mut items, "при");
        assert_eq!(items.len(), 40);
        assert_eq!(items[0].label, "function");
        assert_eq!(items[1].label, "привет");
    }

    #[test]
    fn completion_preserves_unicode_prefix_undo_and_selected_text_rules() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, "obj.при");
        doc.cursors = vec![Cursor::collapsed(7)];
        accept(&mut doc, "пример");
        assert_eq!(doc.buffer.text(), "obj.пример");
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), "obj.при");
        doc.cursors = vec![Cursor::selection(4, 7)];
        accept(&mut doc, "привет");
        assert_eq!(doc.buffer.text(), "obj.привет");
    }
}
