//! Stricter than the explicit command. A declined expansion leaves Tab to the editor.
use vsr_config::Settings;
use vsr_core::LanguageId;
use vsr_editor::EditorDocument;

pub(crate) const TRIGGER_ON_TAB: &str = "emmet.triggerExpansionOnTab";

// Tab runs synchronously. Above this limit leave full-context work to the explicit command.
const MAX_TAB_BYTES: usize = 64 * 1024;

pub(crate) fn expand_on_tab(settings: &Settings, doc: &mut EditorDocument) -> bool {
    if settings.extra.get(TRIGGER_ON_TAB).and_then(|v| v.as_bool()) != Some(true)
        || doc.buffer.len_bytes() > MAX_TAB_BYTES
    {
        return false;
    }
    let [cursor] = doc.cursors.as_slice() else { return false };
    let head = cursor.head;
    if !cursor.is_collapsed() || head == 0 || head > doc.buffer.len_chars() {
        return false;
    }
    match doc.language {
        LanguageId::Html if html_candidate(doc, head).is_some() => {}
        // A semicolon already typed by the user ends a declaration.
        LanguageId::Css
            if doc
                .buffer
                .char_at(head - 1)
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '%') => {}
        _ => return false,
    }
    super::expand_document(doc)
}

fn html_candidate(doc: &EditorDocument, head: usize) -> Option<()> {
    let line = doc.buffer.char_to_line(head);
    let start = doc.buffer.line_to_char(line);
    if head - start > 512 || head != start + doc.buffer.line_len_chars(line) {
        return None;
    }
    let text = doc.buffer.slice_chars(start, head);
    let abbr = text.trim_start_matches([' ', '\t']);
    let root = abbr.split(['.', '#', '[', '{', '*', '+', '>']).next()?;
    // The explicit command accepts arbitrary custom tags. On Tab a plain word or a
    // sentence ending in a valid tag must not be interpreted as a custom element.
    const TAGS: &[&str] = &[
        "div", "span", "p", "a", "ul", "ol", "li", "nav", "main", "section", "article", "header",
        "footer", "aside", "form", "input", "label", "button", "img", "br", "hr", "table", "tr",
        "td", "h1", "h2", "h3", "h4", "h5", "h6",
    ];
    if !(abbr.starts_with(['.', '#']) || TAGS.contains(&root))
        || super::operators(abbr).any(|(_, c)| c.is_whitespace())
    {
        return None;
    }

    // Replace the abbreviation in a private snapshot with a single inert text token.
    // Its operators and quoted attribute values must not change the surrounding parse.
    let mut source = doc.buffer.text();
    let end = doc.buffer.char_to_byte(head);
    let offset = end - abbr.len();
    source.replace_range(offset..end, "x");
    let (language, _) = vsr_syntax::grammar_spec(LanguageId::Html)?;
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&language).ok()?;
    let tree = parser.parse(source.as_bytes(), None)?;
    let root = tree.root_node();
    let mut node = root.descendant_for_byte_range(offset, offset + 1)?;
    if root.has_error()
        || node.kind() != "text"
        || node.utf8_text(source.as_bytes()).ok()?.trim() != "x"
    {
        return None;
    }
    // Limit automatic expansion to document text or known markup containers.
    // This also excludes comments, tag attributes, raw text and preformatted code.
    for _ in 0..64 {
        let parent = node.parent()?;
        if parent.kind() == "document" {
            return Some(());
        }
        if parent.kind() != "element" {
            return None;
        }
        let name = parent.named_child(0)?.named_child(0)?.utf8_text(source.as_bytes()).ok()?;
        const CONTAINERS: &[&str] = &[
            "html", "body", "main", "div", "nav", "header", "footer", "aside", "section",
            "article", "form", "ul", "ol", "li", "table", "tbody", "thead", "tr", "td", "template",
        ];
        if !CONTAINERS.iter().any(|tag| name.eq_ignore_ascii_case(tag)) {
            return None;
        }
        node = parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder_settings::Scope;
    use vsr_editor::Cursor;

    fn document(marked: &str) -> EditorDocument {
        let (left, right) = marked.split_once('|').unwrap();
        let mut doc = EditorDocument::from_text(
            vsr_core::DocumentId(1),
            None,
            LanguageId::Html,
            &format!("{left}{right}"),
        );
        doc.cursors = vec![Cursor::collapsed(left.chars().count())];
        doc
    }

    #[test]
    fn only_a_user_boolean_can_enable_tab() -> anyhow::Result<()> {
        let mut settings = Settings::from_jsonc(r#"{"emmet.triggerExpansionOnTab":"true"}"#)?;
        let mut doc = document("div|");
        for scope in [Scope::Workspace, Scope::SavedWorkspace, Scope::Folder] {
            scope.apply(&mut settings, serde_json::json!({"emmet.triggerExpansionOnTab":true}))?;
            assert!(!expand_on_tab(&settings, &mut doc));
        }
        Scope::User
            .apply(&mut settings, serde_json::json!({"emmet.triggerExpansionOnTab":true}))?;
        assert!(expand_on_tab(&settings, &mut doc));
        assert_eq!(doc.buffer.text(), "<div></div>");
        Ok(())
    }

    #[test]
    fn numbered_list_on_tab_preserves_unicode_crlf_caret_and_one_step_history() {
        let settings = Settings::from_jsonc(r#"{"emmet.triggerExpansionOnTab":true}"#).unwrap();
        let mut doc = document("<main title='猫'>\r\n  ul>.item$*2>a{🌍 $}|\r\n</main>");
        let original = doc.buffer.text();
        let caret = doc.primary_cursor();
        assert!(expand_on_tab(&settings, &mut doc));
        let html = concat!(
            "<main title='猫'>\r\n  <ul>",
            r#"<li class="item1"><a>🌍 1</a></li><li class="item2"><a>🌍 2</a></li>"#,
            "</ul>\r\n</main>"
        );
        assert_eq!(doc.buffer.text(), html);
        let expanded = Cursor::collapsed(html.split_once("</a>").unwrap().0.chars().count());
        assert_eq!(doc.primary_cursor(), expanded);
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), original);
        assert_eq!(doc.primary_cursor(), caret);
        assert!(!doc.undo());
        assert!(doc.redo());
        assert_eq!(doc.buffer.text(), html);
        assert_eq!(doc.primary_cursor(), expanded);
    }

    #[test]
    fn html_requires_an_isolated_abbreviation_in_markup() {
        let settings = Settings::from_jsonc(r#"{"emmet.triggerExpansionOnTab":true}"#).unwrap();
        let mut doc = document("<main title='猫'>\r\n  ul>li.item*2|\r\n</main>");
        assert!(expand_on_tab(&settings, &mut doc));
        assert_eq!(
            doc.buffer.line_content(1),
            "  <ul><li class=\"item\"></li><li class=\"item\"></li></ul>"
        );
        for marked in [
            "unknown|",
            "a sentence div|",
            "div| trailing",
            "<div|>",
            "<div\n  div|\n></div>",
            "<a href=\"\n  div|\n\">link</a>",
            "<!--\n div|\n-->",
            "<!--\n ul>.item$*3|\n-->",
            "<a href=\"\n  ul>li.item$*3|\n\">link</a>",
            "text ul>li.item$*3|",
            "ul>.item$*101|",
            "ul>.item$@*3|",
            "<!--\n div|",
            "<script>\n  ul>li|\n</script>",
            "<textarea>\n div|\n</textarea>",
            "<pre>\n div|\n</pre>",
            "<p>\n div|\n</p>",
            "div|.item",
        ] {
            let mut doc = document(marked);
            assert!(!expand_on_tab(&settings, &mut doc), "{marked}");
            assert!(!doc.undo());
        }
    }

    #[test]
    fn large_documents_keep_explicit_expansion() {
        let settings = Settings::from_jsonc(r#"{"emmet.triggerExpansionOnTab":true}"#).unwrap();
        let mut doc = document(&format!("div|\n{}", "猫".repeat(MAX_TAB_BYTES / 3)));
        assert!(!expand_on_tab(&settings, &mut doc));
        assert!(crate::emmet::expand_document(&mut doc));
        assert_eq!(doc.buffer.line_content(0), "<div></div>");
    }
}
