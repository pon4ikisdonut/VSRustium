use super::super::expand_document;
use super::*;
use vsr_core::{DocumentId, LanguageId};
use vsr_editor::{Cursor, EditorDocument};

fn document(marked: &str) -> EditorDocument {
    let (left, right) = marked.split_once('|').unwrap();
    let mut doc =
        EditorDocument::from_text(DocumentId(1), None, LanguageId::Css, &format!("{left}{right}"));
    doc.cursors = vec![Cursor::collapsed(left.chars().count())];
    doc
}

fn assert_unchanged(mut doc: EditorDocument) {
    let text = doc.buffer.text();
    let cursors = doc.cursors.clone();
    let version = doc.version;
    assert!(!expand_document(&mut doc), "{:.80}", text);
    assert_eq!(doc.cursors, cursors);
    assert_eq!(doc.version, version);
    assert_eq!(doc.buffer.text(), text);
    assert!(!doc.undo());
}

#[test]
fn expands_common_declarations() {
    for (abbr, expected) in [
        ("m10-20", "margin: 10px 20px;"),
        ("m-10--2rem-0-5p", "margin: -10px -2rem 0 5%;"),
        ("mt-.5", "margin-top: -0.5em;"),
        ("p0", "padding: 0;"),
        ("p1e-2r", "padding: 1em 2rem;"),
        ("w100p", "width: 100%;"),
        ("h90vh", "height: 90vh;"),
        ("l-25%", "left: -25%;"),
        ("bgc#fff", "background-color: #fff;"),
        ("c#00FE12", "color: #00FE12;"),
        ("d:f", "display: flex;"),
        ("dib", "display: inline-block;"),
        ("pos:a", "position: absolute;"),
        ("fz14", "font-size: 14px;"),
        ("lh1.5", "line-height: 1.5;"),
        ("op.5", "opacity: 0.5;"),
        ("z-1", "z-index: -1;"),
    ] {
        let mut doc = document(&format!(".card {{ {abbr}| }}"));
        assert!(expand_document(&mut doc), "{abbr}");
        assert_eq!(doc.buffer.text(), format!(".card {{ {expected} }}"));
        assert_eq!(doc.primary_cursor(), Cursor::collapsed(".card { ".len() + expected.len()));
    }
}

#[test]
fn keeps_unicode_crlf_and_one_history_entry() {
    let before =
        "@media screen {\r\n.猫😀 { content: \"};\\\"\"; /* ; { */\r\n\tm10-20|;\r\n}\r\n}";
    let mut doc = document(before);
    let after = document(&before.replace("m10-20|;", "margin: 10px 20px;|"));
    let original = doc.buffer.text();
    let cursors = doc.cursors.clone();
    assert!(expand_document(&mut doc));
    assert_eq!(doc.buffer.text(), after.buffer.text());
    assert_eq!(doc.cursors, after.cursors);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), original);
    assert_eq!(doc.cursors, cursors);
    assert!(!doc.undo());
    assert!(doc.redo());
    assert_eq!(doc.buffer.text(), after.buffer.text());
    assert_eq!(doc.cursors, after.cursors);
}

#[test]
fn handles_a_semicolon_on_either_side_and_a_standalone_abbreviation() {
    for (before, after) in [
        ("a{p0;| color:red}", "a{padding: 0;| color:red}"),
        ("a{p0| \t;}", "a{padding: 0 \t;|}"),
        ("a{p0|", "a{padding: 0;|"),
        ("\tw100p|\r\n", "\twidth: 100%;|\r\n"),
    ] {
        let mut doc = document(before);
        let expected = document(after);
        assert!(expand_document(&mut doc));
        assert_eq!(doc.buffer.text(), expected.buffer.text());
        assert_eq!(doc.cursors, expected.cursors);
    }
}

#[test]
fn rejects_partial_tokens_invalid_units_and_ambiguous_values() {
    for abbr in [
        "p-5",
        "m-",
        "m--1",
        "m10-",
        "p1--1",
        "mt2-3",
        "m1-2-3-4-5",
        "fz1..2",
        "w.",
        "w20xyz",
        "z1.5",
        "z2px",
        "op2",
        "op-1",
        "c#zz1",
        "bgc#01234",
        "d:foo",
        "color:red",
        "padding:0",
        "p:0",
        ".m10",
        "猫m10",
        "m1234567890123",
    ] {
        assert_unchanged(document(&format!("a {{ {abbr}| }}")));
    }
}

#[test]
fn refuses_non_declaration_contexts_and_unfinished_tokens() {
    for input in [
        "a { /*\r\n; m10|\r\n*/ }",
        "a { // ignored; m10|\n}",
        "a { content: 'abc; m10|;'; }",
        "a { content: \"abc\\\"; m10|;\"; }",
        "a { background: url(x; m10|;); }",
        "a { --name: { m10| }; }",
        "a { color: m10|; }",
        "a { color:\r\n  m10|\r\n}",
        "a { w10|0p; }",
        "a { m10|px; }",
        "a { m10|:hover {} }",
        "a { m10|\n  { color:red } }",
        "m10| { color:red }",
        "@media screen { m10| }",
        "a {} m10|",
        "a { [ ) ; m10| }",
        "a { m10|😀 }",
    ] {
        assert_unchanged(document(input));
    }
}

#[test]
fn only_one_collapsed_css_caret_is_eligible() {
    let mut doc = document("a{m10|}");
    doc.language = LanguageId::PlainText;
    assert_unchanged(doc);
    for cursors in [
        vec![],
        vec![Cursor::selection(2, 5)],
        vec![Cursor::selection(5, 2)],
        vec![Cursor::collapsed(1), Cursor::collapsed(5)],
        vec![Cursor::collapsed(usize::MAX)],
    ] {
        let mut doc = document("a{m10|}");
        doc.cursors = cursors;
        assert_unchanged(doc);
    }
}

#[test]
fn bounds_token_size_nesting_and_utf8_document_bytes() {
    let longest = format!("m{}", ["123456789012rem"; 4].join("-"));
    assert_eq!(longest.len(), MAX_ABBR_BYTES);
    assert!(expand_document(&mut document(&format!("{longest}|"))));
    assert_unchanged(document(&format!("m-{}|", &longest[1..])));
    let nested = "a{".repeat(MAX_DEPTH);
    assert!(expand_document(&mut document(&format!("{nested}p0|"))));
    assert_unchanged(document(&format!("{nested}b{{p0|")));

    let prefix = "a{p0";
    let at_limit = format!(
        "{prefix}|}}/*猫{}*/",
        " ".repeat(MAX_DOCUMENT_BYTES - prefix.len() - "}/*猫*/".len())
    );
    assert!(expand_document(&mut document(&at_limit)));
    assert_unchanged(document(&format!("{at_limit} ")));
}
