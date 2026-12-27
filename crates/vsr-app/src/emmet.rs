//! Bounded HTML abbreviation expansion for the editor command.
use crate::VsrAppState;
use vsr_core::{LanguageId, NotificationLevel};
use vsr_editor::{Cursor, EditGroup, EditOp, EditorDocument};

pub(crate) fn expand(state: &mut VsrAppState) {
    if state.active_doc_mut().is_some_and(expand_document) {
        state.invalidate_snippet_session();
    } else {
        state.toast(
            NotificationLevel::Info,
            "Place one caret after an HTML abbreviation such as ul>li.item*3",
        );
    }
}

fn expand_document(doc: &mut EditorDocument) -> bool {
    let cursor = doc.primary_cursor();
    if doc.language != LanguageId::Html || doc.cursors.len() != 1 || !cursor.is_collapsed() {
        return false;
    }
    let line = doc.buffer.line_to_char(doc.cursor_position().line);
    let prefix = doc.buffer.slice_chars(line.max(cursor.head.saturating_sub(513)), cursor.head);
    let abbr = prefix.rsplit(char::is_whitespace).next().unwrap_or_default();
    if abbr.len() > 512 || !abbr.is_ascii() {
        return false;
    }
    let Some(text) = render(abbr, 0) else {
        return false;
    };
    let start = cursor.head - abbr.len();
    let caret = start + text.find("</").unwrap_or(text.len());
    doc.apply_ops(
        vec![EditOp::new(start, abbr.to_owned(), text)],
        vec![Cursor::collapsed(caret)],
        EditGroup::Command,
    );
    true
}

// A child operator applies to the last sibling, as in header+main>article.
fn render(input: &str, depth: usize) -> Option<String> {
    if depth > 24 {
        return None;
    }
    let (level, child) = match input.split_once('>') {
        Some((level, rest)) => (level, Some(render(rest, depth + 1)?)),
        None => (input, None),
    };
    let mut siblings = level.split('+').peekable();
    let mut out = String::new();
    while let Some(node) = siblings.next() {
        let (selector, count) = match node.split_once('*') {
            Some((name, n)) => (name, n.parse::<usize>().ok()?),
            None => (node, 1),
        };
        if !(1..=100).contains(&count) || selector.is_empty() {
            return None;
        }
        let (name, mut suffix) =
            selector.split_at(selector.find(['.', '#']).unwrap_or(selector.len()));
        let tag = if name.is_empty() { "div" } else { name };
        if !tag.as_bytes()[0].is_ascii_alphabetic() || !identifier(tag) {
            return None;
        }
        let mut id = None;
        let mut classes = Vec::new();
        while !suffix.is_empty() {
            let (kind, rest) = suffix.split_at(1);
            let (value, next) = rest.split_at(rest.find(['.', '#']).unwrap_or(rest.len()));
            if !identifier(value) {
                return None;
            }
            if kind == "." {
                classes.push(value);
            } else if id.replace(value).is_some() {
                return None;
            }
            suffix = next;
        }
        let mut element = format!("<{tag}");
        if let Some(value) = id {
            element.push_str(&format!(" id=\"{value}\""));
        }
        if !classes.is_empty() {
            element.push_str(&format!(" class=\"{}\"", classes.join(" ")));
        }
        element.push('>');
        let content = if siblings.peek().is_none() { child.as_deref() } else { None };
        if matches!(
            tag,
            "area"
                | "base"
                | "br"
                | "col"
                | "embed"
                | "hr"
                | "img"
                | "input"
                | "link"
                | "meta"
                | "param"
                | "source"
                | "track"
                | "wbr"
        ) {
            if content.is_some() {
                return None;
            }
        } else {
            element.push_str(content.unwrap_or_default());
            element.push_str(&format!("</{tag}>"));
        }
        if out.len() + element.len() * count > 65536 {
            return None;
        }
        for _ in 0..count {
            out.push_str(&element);
        }
    }
    Some(out)
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_core::DocumentId;

    #[test]
    fn nested_and_void_elements() {
        assert_eq!(
            render("br+.list#x>li.item*2", 0).unwrap(),
            r#"<br><div id="x" class="list"><li class="item"></li><li class="item"></li></div>"#
        );
    }
    #[test]
    fn rejects_invalid_and_oversized_input() {
        for input in ["", "div.", "#a#b", "p+", "img>span", "li*0", "p*100>b*100>i*100", "a[title]"]
        {
            assert!(render(input, 0).is_none());
        }
    }
    #[test]
    fn unicode_prefix_and_single_undo() {
        let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Html, "猫 ul>li");
        doc.cursors = vec![Cursor::collapsed(7)];
        assert!(expand_document(&mut doc));
        assert_eq!(doc.primary_cursor().head, 10);
        assert_eq!(doc.buffer.line_content(0), "猫 <ul><li></li></ul>");
        doc.undo();
        assert_eq!(doc.buffer.line_content(0), "猫 ul>li");
    }
}
