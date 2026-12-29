use vsr_core::{DocumentId, LanguageId};
use vsr_editor::{EditorDocument, FindEngine, FindOptions, Result, TextBuffer};

fn regex(query: &str) -> FindOptions {
    FindOptions { query: query.into(), use_regex: true, ..Default::default() }
}

fn document(text: &str) -> EditorDocument {
    EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, text)
}

#[test]
fn find_selection_keeps_real_word_and_line_boundaries_and_limits_greedy_matches() -> Result<()> {
    let b = TextBuffer::from_text("якотZ кот!🔎\r\nкот\r\nх");
    let options = FindOptions { query: "кот".into(), whole_word: true, ..Default::default() };
    for r in [1..4, 1..5, 0..4] {
        assert!(FindEngine::index_in_selection(&b, &options, r)?.is_empty());
    }
    let hits = FindEngine::index_in_selection(&b, &options, 1..9)?;
    assert_eq!(hits.len(), 1);
    let hit = hits.get(&b, 0).expect("word");
    assert_eq!((hit.char_start, hit.char_end), (6, 9));
    for query in [r"\A", r"\z", "^", "$"] {
        assert!(FindEngine::index_in_selection(&b, &regex(query), 1..4)?.is_empty(), "{query}");
    }
    let line = FindEngine::index_in_selection(&b, &regex("^кот$"), 13..16)?;
    assert_eq!(line.len(), 1);
    assert_eq!(line.get(&b, 0).expect("CRLF line").range.start.line, 1);
    let hit = FindEngine::index_in_selection(&b, &regex(".+"), 1..4)?.get(&b, 0).expect("greedy");
    assert_eq!((hit.char_start, hit.char_end), (1, 4));
    Ok(())
}

#[test]
fn find_selection_replacement_keeps_context_offsets_and_undo_for_captures() -> Result<()> {
    let source = "x🌲x x🌲x\r\nx🌲x x🌲x";
    let mut doc = document(source);
    let options = regex("(?P<a>x)(🌲)x");
    let range = 4..12;
    let hit = FindEngine::index_in_selection(&doc.buffer, &options, range.clone())?
        .get(&doc.buffer, 1)
        .expect("second");
    assert_eq!((hit.char_start, hit.char_end), (9, 12));
    assert_eq!(doc.replace_in_selection(&options, 4..7, Some(&hit), "wrong")?, 0);
    assert_eq!(doc.replace_in_selection(&options, range.clone(), Some(&hit), "$2$a")?, 1);
    assert_eq!(doc.buffer.text(), "x🌲x x🌲x\r\n🌲x x🌲x");
    assert!(doc.undo());
    assert_eq!(doc.replace_in_selection(&options, range, None, "$2$a")?, 2);
    assert_eq!(doc.buffer.text(), "x🌲x 🌲x\r\n🌲x x🌲x");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), source);
    assert!(!doc.history.can_undo());
    assert!(doc.redo());
    assert_eq!(doc.buffer.text(), "x🌲x 🌲x\r\n🌲x x🌲x");
    Ok(())
}

#[test]
fn find_selection_zero_width_hits_never_split_crlf_or_prefix_an_unselected_line() -> Result<()> {
    let mut doc = document("a\r\nb\r\nc");
    for r in [2..4, 1..5, 3..3, 3..8] {
        assert!(doc.replace_in_selection(&regex("."), r, None, "X").is_err());
    }
    for query in [r"\r", r"\n"] {
        assert_eq!(doc.replace_in_selection(&regex(query), 0..7, None, "_")?, 0);
    }
    assert_eq!(doc.replace_in_selection(&regex("^|$"), 3..6, None, "|")?, 2);
    assert_eq!(doc.buffer.text(), "a\r\n|b|\r\nc");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "a\r\nb\r\nc");
    assert!(!doc.history.can_undo());
    Ok(())
}

#[test]
fn find_selection_seek_and_limits_are_relative_to_the_window() -> Result<()> {
    let prefix = "Ж".repeat(vsr_editor::find::MAX_SELECTION_BYTES);
    let start = prefix.chars().count();
    let mut doc = document(&format!("{prefix}{}!", "🌲".repeat(130)));
    let options = regex("🌲");
    let end = start + 130;
    assert!(doc.replace_in_selection(&options, 0..end, None, "").is_err());
    let hits = FindEngine::index_in_selection(&doc.buffer, &options, start..end)?;
    assert_eq!(hits.len(), 130);
    assert_eq!(hits.get(&doc.buffer, 129).expect("third checkpoint").char_start, end - 1);
    assert_eq!(hits.at_or_after(start + 65), Some((65, start + 65..start + 66)));
    assert_eq!(doc.replace_in_selection(&options, start..end, None, "")?, 130);
    assert_eq!(doc.buffer.text(), format!("{prefix}!"));
    Ok(())
}
