//! Bounded HTML and CSS abbreviation expansion for the editor command.
mod css;
mod tab;

pub(crate) use tab::{expand_on_tab, TRIGGER_ON_TAB};

use crate::VsrAppState;
use vsr_core::{LanguageId, NotificationLevel};
use vsr_editor::{Cursor, EditGroup, EditOp, EditorDocument};

pub(crate) fn expand(state: &mut VsrAppState) {
    if state.active_doc_mut().is_some_and(expand_document) {
        state.invalidate_snippet_session();
    } else {
        state.toast(
            NotificationLevel::Info,
            "Place one caret after an HTML abbreviation (ul>li.item*3) or CSS shorthand (m10-20)",
        );
    }
}

fn expand_document(doc: &mut EditorDocument) -> bool {
    let cursor = doc.primary_cursor();
    if doc.cursors.len() != 1 || !cursor.is_collapsed() || cursor.head > doc.buffer.len_chars() {
        return false;
    }
    let expansion = match doc.language {
        LanguageId::Html => html_edit(doc, cursor.head),
        LanguageId::Css => css::edit(&doc.buffer, cursor.head),
        _ => None,
    };
    let Some((op, caret)) = expansion else {
        return false;
    };
    doc.apply_ops(vec![op], vec![Cursor::collapsed(caret)], EditGroup::Command);
    true
}

fn html_edit(doc: &EditorDocument, head: usize) -> Option<(EditOp, usize)> {
    let line = doc.buffer.line_to_char(doc.cursor_position().line);
    let prefix = doc.buffer.slice_chars(line.max(head.saturating_sub(513)), head);
    let abbr = &prefix[operators(&prefix)
        .filter(|(_, c)| c.is_whitespace())
        .map(|(i, c)| i + c.len_utf8())
        .last()
        .unwrap_or(0)..];
    if abbr.len() > 512 {
        return None;
    }
    let text = render(abbr, 0)?;
    let start = head - abbr.chars().count();
    let caret = start + text[..text.find("</").unwrap_or(text.len())].chars().count();
    Some((EditOp::new(start, abbr.to_owned(), text), caret))
}

// Attribute values and text may contain operators, spaces and Unicode.
fn operators(input: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    let mut group = None;
    let mut quote = None;
    input.char_indices().filter(move |&(_, c)| {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if let Some(end) = group {
            if c == end {
                group = None;
            } else if end == ']' && matches!(c, '"' | '\'') {
                quote = Some(c);
            }
        } else {
            match c {
                '[' => group = Some(']'),
                '{' => group = Some('}'),
                _ => return true,
            }
        }
        false
    })
}

fn split(input: &str, op: char) -> Option<(&str, &str)> {
    let (i, _) = operators(input).find(|&(_, c)| c == op)?;
    Some((&input[..i], &input[i + 1..]))
}

fn attributes(mut input: &str) -> Option<String> {
    let mut out = String::new();
    while !input.is_empty() {
        let end = input.find(|c: char| c == '=' || c.is_whitespace()).unwrap_or(input.len());
        let name = &input[..end];
        if !identifier(name) {
            return None;
        }
        input = &input[end..];
        let value = if let Some(rest) = input.strip_prefix('=') {
            if let Some(q @ ('"' | '\'')) = rest.chars().next() {
                let (value, tail) = rest[1..].split_once(q)?;
                if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
                    return None;
                }
                input = tail;
                value
            } else {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                input = &rest[end..];
                &rest[..end]
            }
        } else {
            ""
        };
        out.push_str(&format!(" {name}=\"{}\"", value.replace('"', "&quot;")));
        input = input.trim_start();
    }
    Some(out)
}

// A child operator applies to the last sibling, as in header+main>article.
fn render(input: &str, depth: usize) -> Option<String> {
    if depth > 24 {
        return None;
    }
    let (level, child) = match split(input, '>') {
        Some((level, rest)) => (level, Some(render(rest, depth + 1)?)),
        None => (input, None),
    };
    let mut start = 0;
    let mut siblings = operators(level)
        .filter_map(|(i, c)| (c == '+').then_some(i))
        .chain([level.len()])
        .map(|end| {
            let node = &level[start..end];
            start = end + 1;
            node
        })
        .peekable();
    let mut out = String::new();
    while let Some(node) = siblings.next() {
        let (selector, count) = match split(node, '*') {
            Some((name, n)) => (name, n.parse::<usize>().ok()?),
            None => (node, 1),
        };
        if !(1..=100).contains(&count) || selector.is_empty() {
            return None;
        }
        let (selector, text) = if selector.ends_with('}') {
            let (selector, text) = selector.strip_suffix('}')?.rsplit_once('{')?;
            (selector, Some(text))
        } else {
            (selector, None)
        };
        let (selector, attrs) = if let Some((head, attrs)) = selector.split_once('[') {
            (head, attributes(attrs.strip_suffix(']')?.trim())?)
        } else {
            (selector, String::new())
        };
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
        element.push_str(&attrs);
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
            if content.is_some() || text.is_some() {
                return None;
            }
        } else {
            element.push_str(text.unwrap_or_default());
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
        for input in [
            "",
            "div.",
            "#a#b",
            "p+",
            "img>span",
            "li*0",
            "p*100>b*100>i*100",
            "a[title",
            "img{foo}",
            "a[title=\"oops]",
        ] {
            assert!(render(input, 0).is_none());
        }
    }
    #[test]
    fn attributes_and_unicode_text() {
        let abbr = r#"a.link[href="/a+b" title='A > B']{Два + три}"#;
        let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Html, abbr);
        doc.cursors = vec![Cursor::collapsed(abbr.chars().count())];
        assert!(expand_document(&mut doc));
        let html = r#"<a class="link" href="/a+b" title="A > B">Два + три</a>"#;
        assert_eq!(doc.buffer.line_content(0), html);
        assert_eq!(doc.primary_cursor().head, html.chars().count() - 4);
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
