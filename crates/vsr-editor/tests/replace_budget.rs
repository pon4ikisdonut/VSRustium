use vsr_core::{DocumentId, LanguageId};
use vsr_editor::{EditorDocument, EditorError, FindEngine, FindOptions, Result};

fn doc(source: &str) -> EditorDocument {
    EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, source)
}

fn regex(query: &str) -> FindOptions {
    FindOptions { query: query.into(), use_regex: true, case_sensitive: true, ..Default::default() }
}

#[test]
fn replace_budget_matches_regex_expansion_and_preserves_undo() -> Result<()> {
    let source = "δ42 δ7 δ «🦀»\r\nδ2δ8\nδ2\rδ\u{2028}δ42";
    for query in [r"(?P<base>δ)(\d+)?", r"(?P<base>δ)(\d+)|🦀", r"\b", r"^", r"\r\n?", r"$"] {
        let options = regex(query);
        let re = FindEngine::compile(&options)?.expect("pattern");
        let matches = re.find_iter(source).count();
        for replacement in [
            "$$ $base $$0",
            "${base}.$2+$2",
            "$1a${1}λ${2}",
            "$0:$0",
            "λ$",
            "$missing",
            "\r\n$1",
            "δ",
            "",
            "$$$$",
            "${no-brace",
            "${9999}",
            "🦀$0${base}$0🦀",
            "$0001",
            "${}",
        ] {
            let expected = re.replace_all(source, replacement);
            let mut d = doc(source);
            assert_eq!(d.replace_all(&options, replacement)?, matches);
            assert_eq!(d.buffer.text(), expected, "{query} -> {replacement}");
            if expected != source {
                assert!(d.undo());
                assert_eq!(d.buffer.text(), source);
                assert!(d.redo());
                assert_eq!(d.buffer.text(), expected);
            }
            let mut d = doc(source);
            if let Some(hit) = FindEngine::find_next(&d.buffer, &options, 0, false)? {
                assert!(d.replace_one(&options, &hit, replacement)?);
                assert_eq!(
                    d.buffer.text(),
                    re.replace(source, replacement),
                    "{query} -> {replacement}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn replace_budget_dense_literals_keep_counts_rows_and_original_endings() -> Result<()> {
    let chunk = "δ ".repeat(65_536);
    let source = format!("{chunk}\r\nδ\u{85}δ\u{2028}δ\u{2029}δ\x0bδ\x0cδ\rδ\nδ");
    let mut d = doc(&source);
    let opts = FindOptions { query: "δ".into(), case_sensitive: true, ..Default::default() };
    d.toggle_breakpoint(2);
    d.toggle_breakpoint(8);
    let points = d.breakpoints.clone();
    let (edits, count) = FindEngine::build_replace_all_ops(&d.buffer, &opts, "$1")?;
    assert_eq!(count, 65_544);
    assert!((2..=4).contains(&edits.len()));
    assert!(edits.windows(2).all(|p| p[0].start_char > p[1].start_char));
    assert_eq!(d.replace_all(&opts, "$1")?, count);
    assert_eq!(d.take_journal().len(), edits.len());
    assert_eq!(d.take_pending_syntax_edits().len(), edits.len());
    assert_eq!(d.breakpoints, points);
    assert_eq!(d.buffer.text(), source.replace('δ', "$1"));
    assert!(d.undo());
    assert_eq!(d.buffer.text(), source);
    assert_eq!(d.breakpoints, points);
    assert!(!d.is_dirty());
    Ok(())
}

#[test]
fn replace_budget_many_rows_keep_breakpoints_on_their_original_lines() -> Result<()> {
    let source = "delta\r\n".repeat(65_537);
    let mut d = doc(&source);
    let opts = regex("delta");
    for row in [0, 1, 16_384, 32_768, 65_536] {
        d.toggle_breakpoint(row);
    }
    let markers = d.breakpoints.clone();
    assert_eq!(d.replace_all(&opts, "η")?, 65_537);
    assert_eq!(d.buffer.text(), "η\r\n".repeat(65_537));
    assert_eq!(d.breakpoints, markers);
    assert!(d.take_journal().len() < 8);
    assert!(d.undo());
    assert_eq!(d.buffer.text(), source);
    assert_eq!(d.breakpoints, markers);
    assert!(d.redo());
    assert_eq!(d.breakpoints, markers);
    assert_eq!(d.buffer.text(), "η\r\n".repeat(65_537));
    Ok(())
}

#[test]
fn replace_budget_large_backreference_or_too_many_rows_cannot_partially_edit() -> Result<()> {
    for (source, opts, value) in [
        (format!("δ\n{}", "δ".repeat(32_768)), regex("(δ+)"), "$1".repeat(1025)),
        ("a\n".repeat(65_537), regex("a"), String::from("b\n")),
        ("a".repeat(1025), regex("(b)?a"), "$1".repeat(8192)),
        ("a".into(), regex("a"), "$".repeat(65_537)),
    ] {
        let mut d = doc(&source);
        d.toggle_breakpoint(0);
        let version = d.version;
        let cursors = d.cursors.clone();
        let err = d.replace_all(&opts, &value).expect_err("over budget");
        assert!(matches!(err, EditorError::ReplacementLimit(_)));
        assert_eq!(d.version, version);
        assert_eq!(d.cursors, cursors);
        assert!(d.breakpoints.contains(&0));
        assert_eq!(d.buffer.text(), source);
        assert!(!d.has_pending_syntax_edits() && !d.has_journal());
        assert!(!d.is_dirty() && !d.undo());
    }
    let source = "δ".repeat(32_768);
    let mut d = doc(&source);
    let opts = regex("(δ+)");
    let hit = FindEngine::find_next(&d.buffer, &opts, 0, false)?.expect("match");
    assert!(matches!(
        d.replace_one(&opts, &hit, &"$1".repeat(1025)),
        Err(EditorError::ReplacementLimit(_))
    ));
    assert_eq!(d.buffer.text(), source);
    assert!(!d.has_journal() && !d.is_dirty());
    Ok(())
}
