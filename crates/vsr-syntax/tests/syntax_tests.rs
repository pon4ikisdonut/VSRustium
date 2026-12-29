use tree_sitter::{InputEdit, Point};
use vsr_core::{DocumentId, LanguageId};
use vsr_syntax::{resolve_captures, HighlightKind, HighlightSpan, RawCapture, SyntaxHighlighter};

fn assert_spans_valid(text: &str, spans: &[HighlightSpan], range_start: usize, range_end: usize) {
    let mut prev_end = 0usize;
    for span in spans {
        assert!(span.byte_start < span.byte_end, "empty or inverted span: {span:?}");
        assert!(
            span.byte_start >= prev_end,
            "overlapping/unsorted spans: prev_end={prev_end}, span={span:?}"
        );
        assert!(
            span.byte_start >= range_start && span.byte_end <= range_end,
            "span outside requested range [{range_start}, {range_end}): {span:?}"
        );
        assert!(
            text.is_char_boundary(span.byte_start),
            "byte_start {} is not a UTF-8 boundary",
            span.byte_start
        );
        assert!(
            text.is_char_boundary(span.byte_end),
            "byte_end {} is not a UTF-8 boundary",
            span.byte_end
        );
        // Must slice without panicking.
        let _ = &text[span.byte_start..span.byte_end];
        prev_end = span.byte_end;
    }
}

#[test]
fn all_compiled_grammars_and_queries_load_cleanly() {
    let mut hl = SyntaxHighlighter::new();
    let languages = [
        LanguageId::Rust,
        LanguageId::JavaScript,
        LanguageId::Jsx,
        LanguageId::TypeScript,
        LanguageId::Tsx,
        LanguageId::Json,
        LanguageId::Jsonc,
        LanguageId::Python,
        LanguageId::Html,
        LanguageId::Css,
        LanguageId::Toml,
        LanguageId::Go,
        LanguageId::C,
        LanguageId::Cpp,
        LanguageId::Shell,
        LanguageId::Yaml,
    ];
    for lang in languages {
        let loaded = hl.preload_language(lang).unwrap_or_else(|e| {
            panic!("failed to preload grammar/query for {lang:?}: {e}");
        });
        assert!(loaded, "expected Tree-sitter grammar for {lang:?}");
    }
}

#[test]
fn rust_highlighting_tokens_and_nested_precedence() {
    let mut hl = SyntaxHighlighter::new();
    let src = r#"// fn fake_in_comment() {}
fn greet<'a>(name: &'a str) -> String {
    let msg = "hello\n🌍";
    format!("{} {}", msg, name)
}
"#;
    let spans = hl.highlight_range(LanguageId::Rust, src, 0, src.len());
    assert_spans_valid(src, &spans, 0, src.len());

    let span_for = |needle: &str| {
        let start = src.find(needle).expect("needle exists");
        spans.iter().find(|s| s.byte_start <= start && s.byte_end > start).copied()
    };

    // Comment must win over anything inside the comment line.
    assert_eq!(span_for("fake_in_comment").map(|s| s.kind), Some(HighlightKind::Comment));
    assert_eq!(span_for("fn greet").map(|s| s.kind), Some(HighlightKind::Keyword));
    assert_eq!(span_for("greet").map(|s| s.kind), Some(HighlightKind::Function));
    assert_eq!(span_for("String").map(|s| s.kind), Some(HighlightKind::Type));
    assert_eq!(span_for("\\n").map(|s| s.kind), Some(HighlightKind::Escape));
    assert_eq!(span_for("🌍").map(|s| s.kind), Some(HighlightKind::String));
}

#[test]
fn mid_codepoint_byte_range_stays_utf8_safe() {
    let mut hl = SyntaxHighlighter::new();
    let src = "fn demo() {\r\n    let s = \"Привет 🌍 café\";\r\n    return;\r\n}\r\n";
    let emoji_start = src.find('🌍').expect("emoji");
    // Intentionally slice right inside the 4-byte emoji sequence!
    let spans = hl.highlight_range(LanguageId::Rust, src, emoji_start + 1, src.len());
    // Allowed range snaps outward to valid UTF-8 boundaries.
    assert_spans_valid(src, &spans, emoji_start, src.len());
    assert!(!spans.is_empty());
}

#[test]
fn nested_overlap_resolver_is_deterministic() {
    let text = "abcde";
    let caps = vec![
        RawCapture { byte_start: 0, byte_end: 5, kind: HighlightKind::String, order: 0 },
        RawCapture { byte_start: 2, byte_end: 4, kind: HighlightKind::Escape, order: 1 },
        RawCapture {
            byte_start: 1,
            byte_end: 3,
            kind: HighlightKind::Keyword, // lower than String/Escape
            order: 2,
        },
    ];
    let resolved = resolve_captures(text, 0, text.len(), &caps);
    assert_eq!(
        resolved,
        vec![
            HighlightSpan::new(0, 2, HighlightKind::String),
            HighlightSpan::new(2, 4, HighlightKind::Escape),
            HighlightSpan::new(4, 5, HighlightKind::String),
        ]
    );
}

#[test]
fn incremental_reparse_matches_fresh_parse() {
    let mut hl = SyntaxHighlighter::new();
    let doc_id = DocumentId::new(42);
    let initial = "fn main() {\n    let x = 1;\n}\n";
    hl.reparse(doc_id, 1, LanguageId::Rust, initial, None).expect("initial parse");
    assert!(!hl.has_parse_error(doc_id));

    let one_pos = initial.find('1').expect("1");
    let updated = "fn main() {\n    let x = 999;\n}\n";
    let edit = InputEdit {
        start_byte: one_pos,
        old_end_byte: one_pos + 1,
        new_end_byte: one_pos + 3,
        start_position: Point::new(1, 12),
        old_end_position: Point::new(1, 13),
        new_end_position: Point::new(1, 15),
    };
    hl.reparse(doc_id, 2, LanguageId::Rust, updated, Some(edit)).expect("incremental reparse");
    assert!(!hl.has_parse_error(doc_id));

    let cached_spans =
        hl.highlight_document_range(doc_id, 2, LanguageId::Rust, updated, 0, updated.len());
    let fresh_spans = hl.highlight_range(LanguageId::Rust, updated, 0, updated.len());
    assert_eq!(cached_spans, fresh_spans);
}

#[test]
fn viewport_range_restricts_returned_spans() {
    let mut hl = SyntaxHighlighter::new();
    let src = "let a = 1;\nlet b = 2;\nlet c = 3;\n";
    let line2_start = src.find("let b").expect("line 2");
    let line2_end = src.find("\nlet c").expect("line 2 end");
    let spans = hl.highlight_range(LanguageId::Rust, src, line2_start, line2_end);
    assert_spans_valid(src, &spans, line2_start, line2_end);
    assert!(!spans.is_empty());
}

#[test]
fn markdown_unclosed_links_preserve_other_inline_spans() {
    let text = "[first] [[ draft [notes `café`\n[next]";
    let spans = vsr_syntax::lex_highlight_range(LanguageId::Markdown, text, 0, text.len());
    let tokens: Vec<_> = spans.iter().map(|s| (&text[s.byte_start..s.byte_end], s.kind)).collect();
    assert_eq!(
        tokens,
        [
            ("[first]", HighlightKind::Namespace),
            ("`café`", HighlightKind::String),
            ("[next]", HighlightKind::Namespace),
        ]
    );
}

#[test]
fn lexical_fallback_highlights_yaml_sql_shell_markdown_cpp() {
    let mut hl = SyntaxHighlighter::new();

    let yaml = "# comment\nname: vsrustium\nenabled: true\ncount: 42\n";
    let ys = hl.highlight_range(LanguageId::Yaml, yaml, 0, yaml.len());
    assert_spans_valid(yaml, &ys, 0, yaml.len());
    assert!(ys.iter().any(|s| s.kind == HighlightKind::Comment));
    assert!(ys.iter().any(|s| s.kind == HighlightKind::Property));
    assert!(ys.iter().any(|s| s.kind == HighlightKind::Constant));
    assert!(ys.iter().any(|s| s.kind == HighlightKind::Number));

    let sql = "-- query\nSELECT id FROM users WHERE active = TRUE;\n";
    let ss = hl.highlight_range(LanguageId::Sql, sql, 0, sql.len());
    assert_spans_valid(sql, &ss, 0, sql.len());
    assert!(ss.iter().any(|s| s.kind == HighlightKind::Comment));
    assert!(ss.iter().any(|s| s.kind == HighlightKind::ControlKeyword));
    assert!(ss.iter().any(|s| s.kind == HighlightKind::Constant));

    let sh = "#!/bin/bash\nif [ -n \"$HOME\" ]; then echo hi; fi\n";
    let shs = hl.highlight_range(LanguageId::Shell, sh, 0, sh.len());
    assert_spans_valid(sh, &shs, 0, sh.len());
    assert!(shs.iter().any(|s| s.kind == HighlightKind::Keyword));
    assert!(shs.iter().any(|s| s.kind == HighlightKind::Function));

    let md =
        "# Heading\nUse `cargo test` and [docs](https://example.com)\n```rust\nlet x = 1;\n```\n";
    let ms = hl.highlight_range(LanguageId::Markdown, md, 0, md.len());
    assert_spans_valid(md, &ms, 0, md.len());
    assert!(ms.iter().any(|s| s.kind == HighlightKind::ControlKeyword));
    assert!(ms.iter().any(|s| s.kind == HighlightKind::String));
    assert!(ms.iter().any(|s| s.kind == HighlightKind::Namespace));

    let cpp = "#include <vector>\nint main() { return 0; }\n";
    let cs = hl.highlight_range(LanguageId::Cpp, cpp, 0, cpp.len());
    assert_spans_valid(cpp, &cs, 0, cpp.len());
    assert!(cs.iter().any(|s| s.kind == HighlightKind::Keyword));
    assert!(cs.iter().any(|s| s.kind == HighlightKind::Type));
    assert!(cs.iter().any(|s| s.kind == HighlightKind::Function));
    assert!(cs.iter().any(|s| s.kind == HighlightKind::Number));
}

#[test]
fn reparse_with_edits_handles_multibyte_incremental_updates() {
    use vsr_core::Position;
    use vsr_syntax::SyntaxEdit;

    let mut hl = SyntaxHighlighter::new();
    let doc_id = DocumentId::new(99);
    let initial = "fn main() {\n    let s = \"🌍\";\n    let x = 1;\n}\n";
    hl.reparse_with_edits(doc_id, 1, LanguageId::Rust, initial, &[]).expect("initial parse");

    // Replace "1" with "42" after an emoji on a prior line.
    let one_byte = initial.find('1').expect("1");
    let line_start = initial[..one_byte].rfind('\n').map_or(0, |p| p + 1);
    let col_bytes = one_byte - line_start;
    let updated = "fn main() {\n    let s = \"🌍\";\n    let x = 42;\n}\n";
    let edit = SyntaxEdit {
        start_byte: one_byte,
        old_end_byte: one_byte + 1,
        new_end_byte: one_byte + 2,
        start_pos: Position::new(2, col_bytes),
        old_end_pos: Position::new(2, col_bytes + 1),
        new_end_pos: Position::new(2, col_bytes + 2),
    };
    hl.reparse_with_edits(doc_id, 2, LanguageId::Rust, updated, &[edit])
        .expect("incremental reparse");
    assert!(!hl.has_parse_error(doc_id));

    let inc = hl.highlight_document_range(doc_id, 2, LanguageId::Rust, updated, 0, updated.len());
    let fresh = hl.highlight_range(LanguageId::Rust, updated, 0, updated.len());
    assert_eq!(inc, fresh);
}
