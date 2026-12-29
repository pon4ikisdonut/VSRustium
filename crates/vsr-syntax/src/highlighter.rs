//! Tree-sitter incremental syntax highlighter with per-document tree caching
//! and lexical fallback for languages without a compiled grammar.

use std::collections::HashMap;

use streaming_iterator::StreamingIterator;
use tree_sitter::{InputEdit, Parser, Point, QueryCursor, Tree};
use vsr_core::{DocumentId, LanguageId, Position};

use crate::error::{Result, SyntaxError};
use crate::lexer::lex_highlight_range;
use crate::queries::{compile_grammar, CompiledGrammar};
use crate::resolver::{resolve_captures, RawCapture};
use crate::token::{ceil_char_boundary, floor_char_boundary, HighlightSpan};

mod symbols;
pub use symbols::{Declaration, MAX_DECLARATIONS};

/// Byte-accurate edit descriptor converted directly into [`tree_sitter::InputEdit`]
/// for incremental AST updates.
///
/// `start_pos`, `old_end_pos`, and `new_end_pos` store zero-based line in `.line`
/// and **UTF-8 byte offset within the line** in `.character` (matching Tree-sitter
/// `Point { row, column }` and `vsr_editor::PendingSyntaxEdit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxEdit {
    pub start_byte: usize,
    pub old_end_byte: usize,
    pub new_end_byte: usize,
    pub start_pos: Position,
    pub old_end_pos: Position,
    pub new_end_pos: Position,
}

impl SyntaxEdit {
    /// Converts this edit into a [`tree_sitter::InputEdit`].
    pub fn to_input_edit(self) -> InputEdit {
        InputEdit {
            start_byte: self.start_byte,
            old_end_byte: self.old_end_byte,
            new_end_byte: self.new_end_byte,
            start_position: Point::new(self.start_pos.line, self.start_pos.character),
            old_end_position: Point::new(self.old_end_pos.line, self.old_end_pos.character),
            new_end_position: Point::new(self.new_end_pos.line, self.new_end_pos.character),
        }
    }
}

impl From<SyntaxEdit> for InputEdit {
    fn from(edit: SyntaxEdit) -> Self {
        edit.to_input_edit()
    }
}

struct CachedTree {
    version: u64,
    language: LanguageId,
    tree: Tree,
}

/// Multi-language syntax highlighter backed by Tree-sitter with automatic
/// fallback to a fast lexical highlighter.
///
/// Compiles each grammar lazily on first use and caches parsed [`Tree`]s per
/// [`DocumentId`] so edits can incrementally re-parse and viewport queries stay
/// fast even on very large files.
pub struct SyntaxHighlighter {
    grammars: HashMap<LanguageId, Option<CompiledGrammar>>,
    trees: HashMap<DocumentId, CachedTree>,
    parser: Parser,
}

impl Default for SyntaxHighlighter {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntaxHighlighter {
    /// Creates a new empty syntax highlighter.
    pub fn new() -> Self {
        Self { grammars: HashMap::new(), trees: HashMap::new(), parser: Parser::new() }
    }

    /// Returns `true` if `language` uses a compiled Tree-sitter grammar.
    pub fn has_tree_sitter_grammar(language: LanguageId) -> bool {
        crate::queries::grammar_spec(language).is_some()
    }

    /// Eagerly compiles and validates the grammar and query for `language`.
    ///
    /// Returns `Ok(true)` if a Tree-sitter grammar was loaded, or `Ok(false)`
    /// if the language uses the lexical fallback highlighter.
    pub fn preload_language(&mut self, language: LanguageId) -> Result<bool> {
        if let Some(cached) = self.grammars.get(&language) {
            return Ok(cached.is_some());
        }
        let compiled = compile_grammar(language)?;
        let loaded = compiled.is_some();
        self.grammars.insert(language, compiled);
        Ok(loaded)
    }

    /// Removes the cached syntax tree for a closed document.
    pub fn remove_document(&mut self, doc_id: DocumentId) {
        self.trees.remove(&doc_id);
    }

    /// Clears all cached document syntax trees.
    pub fn clear_cache(&mut self) {
        self.trees.clear();
    }

    /// Byte ranges of enclosing code scopes, outermost first. A missing or
    /// stale tree returns None, distinct from a parsed top-level line.
    /// This only descends the cached path at the requested byte.
    #[must_use]
    pub fn enclosing_scopes(
        &self,
        doc_id: DocumentId,
        version: u64,
        language: LanguageId,
        byte: usize,
    ) -> Option<Vec<std::ops::Range<usize>>> {
        self.enclosing_nodes(doc_id, version, language, byte, true)
    }

    /// Named syntax nodes for smart selection, outermost first. Only inspect
    /// the exact cached revision, never start a parse on the command path.
    #[must_use]
    pub fn selection_ranges(
        &self,
        doc_id: DocumentId,
        version: u64,
        language: LanguageId,
        byte: usize,
    ) -> Option<Vec<std::ops::Range<usize>>> {
        self.enclosing_nodes(doc_id, version, language, byte, false)
    }

    fn enclosing_nodes(
        &self,
        doc_id: DocumentId,
        version: u64,
        language: LanguageId,
        byte: usize,
        scopes_only: bool,
    ) -> Option<Vec<std::ops::Range<usize>>> {
        let cached = self.trees.get(&doc_id)?;
        if (cached.version, cached.language) != (version, language) {
            return None;
        }
        let mut cursor = cached.tree.walk();
        let mut scopes = Vec::new();
        // Bound the cost even in adversarially nested input.
        for _ in 0..128 {
            if cursor.goto_first_child_for_byte(byte).is_none() {
                break;
            }
            let node = cursor.node();
            if !node.byte_range().contains(&byte) {
                break;
            }
            if !scopes_only {
                if node.is_named() && !node.is_error() && !node.is_missing() {
                    scopes.push(node.byte_range());
                }
                continue;
            }
            // Prefer declarations to their blocks: a Python suite starts on
            // its first statement, and an Allman brace may occupy its own line.
            if node.is_named()
                && (node.child_by_field_name("body").is_some()
                    || node.child_by_field_name("consequence").is_some()
                    || matches!(
                        node.kind(),
                        "object"
                            | "array"
                            | "element"
                            | "jsx_element"
                            | "style_element"
                            | "script_element"
                            | "rule_set"
                            | "block_mapping_pair"
                            | "else_clause"
                            | "else_if_clause"
                            | "switch_statement"
                    ))
            {
                scopes.push(node.byte_range());
            }
        }
        Some(scopes)
    }

    /// Incrementally reparses `doc_id` after applying a sequence of [`SyntaxEdit`]s
    /// to its cached syntax tree, allowing Tree-sitter to reuse unchanged subtrees.
    pub fn reparse_with_edits(
        &mut self,
        doc_id: DocumentId,
        version: u64,
        language: LanguageId,
        text: &str,
        edits: &[SyntaxEdit],
    ) -> Result<()> {
        self.parse_with_input_edits(
            doc_id,
            version,
            language,
            text,
            edits.iter().copied().map(SyntaxEdit::to_input_edit),
        )
    }

    /// Incrementally reparses `doc_id` if its `version` or `language` changed.
    ///
    /// Pass `edit` when available so Tree-sitter reuses unchanged subtrees.
    pub fn reparse(
        &mut self,
        doc_id: DocumentId,
        version: u64,
        language: LanguageId,
        text: &str,
        edit: Option<InputEdit>,
    ) -> Result<()> {
        self.parse_with_input_edits(doc_id, version, language, text, edit.into_iter())
    }

    fn parse_with_input_edits(
        &mut self,
        doc_id: DocumentId,
        version: u64,
        language: LanguageId,
        text: &str,
        edits: impl ExactSizeIterator<Item = InputEdit>,
    ) -> Result<()> {
        if !self.preload_language(language)? {
            self.trees.remove(&doc_id);
            return Ok(());
        }

        let old_tree = match self.trees.get(&doc_id) {
            Some(cached) if cached.language == language && cached.version == version => {
                return Ok(());
            }
            Some(cached) if cached.language == language && edits.len() != 0 => {
                // Work on a copy so the cached version stays valid if parsing fails.
                let mut tree = cached.tree.clone();
                for edit in edits {
                    tree.edit(&edit);
                }
                Some(tree)
            }
            _ => None,
        };

        let Some(Some(grammar)) = self.grammars.get(&language) else {
            return Ok(());
        };
        self.parser.set_language(&grammar.language).map_err(|err| SyntaxError::LanguageLoad {
            language: language.display_name(),
            message: err.to_string(),
        })?;

        let new_tree = self
            .parser
            .parse(text, old_tree.as_ref())
            .ok_or(SyntaxError::ParseFailed { language: language.display_name() })?;

        self.trees.insert(doc_id, CachedTree { version, language, tree: new_tree });
        Ok(())
    }

    /// Highlights the byte slice `[byte_start, byte_end)` using the cached tree
    /// for `doc_id` (parsing/reparsing automatically if missing or stale).
    pub fn highlight_document_range(
        &mut self,
        doc_id: DocumentId,
        version: u64,
        language: LanguageId,
        text: &str,
        byte_start: usize,
        byte_end: usize,
    ) -> Vec<HighlightSpan> {
        let start = floor_char_boundary(text, byte_start);
        let end = ceil_char_boundary(text, byte_end).max(start);
        if start >= end {
            return Vec::new();
        }

        if self.reparse(doc_id, version, language, text, None).is_err() {
            return lex_highlight_range(language, text, start, end);
        }

        match (self.grammars.get(&language), self.trees.get(&doc_id)) {
            (Some(Some(grammar)), Some(cached)) => {
                query_range(grammar, &cached.tree, text, start, end)
            }
            _ => lex_highlight_range(language, text, start, end),
        }
    }

    /// Stateless single-shot highlight for `[byte_start, byte_end)` of `text`.
    ///
    /// Convenient for previews, tests, or one-off snippets without a `DocumentId`.
    pub fn highlight_range(
        &mut self,
        language: LanguageId,
        text: &str,
        byte_start: usize,
        byte_end: usize,
    ) -> Vec<HighlightSpan> {
        let start = floor_char_boundary(text, byte_start);
        let end = ceil_char_boundary(text, byte_end).max(start);
        if start >= end {
            return Vec::new();
        }

        if !matches!(self.preload_language(language), Ok(true)) {
            return lex_highlight_range(language, text, start, end);
        }
        let Some(Some(grammar)) = self.grammars.get(&language) else {
            return lex_highlight_range(language, text, start, end);
        };
        if self.parser.set_language(&grammar.language).is_err() {
            return lex_highlight_range(language, text, start, end);
        }
        let Some(tree) = self.parser.parse(text, None) else {
            return lex_highlight_range(language, text, start, end);
        };
        query_range(grammar, &tree, text, start, end)
    }

    /// Returns whether the cached AST for `doc_id` currently contains syntax errors.
    pub fn has_parse_error(&self, doc_id: DocumentId) -> bool {
        self.trees.get(&doc_id).is_some_and(|cached| cached.tree.root_node().has_error())
    }
}

fn query_range(
    grammar: &CompiledGrammar,
    tree: &Tree,
    text: &str,
    start: usize,
    end: usize,
) -> Vec<HighlightSpan> {
    let mut cursor = QueryCursor::new();
    cursor.set_byte_range(start..end);

    let source_bytes = text.as_bytes();
    let mut raw: Vec<RawCapture> = Vec::new();

    let mut matches = cursor.matches(&grammar.query, tree.root_node(), source_bytes);
    while let Some(mat) = matches.next() {
        let pattern_order = mat.pattern_index;
        for capture in mat.captures {
            let range = capture.node.byte_range();
            // Explicitly filter to intersecting captures; callers receive spans
            // clipped strictly to [start, end) and snapped to UTF-8 boundaries.
            if range.end <= start || range.start >= end {
                continue;
            }
            if let Some(&kind) = grammar.capture_kinds.get(capture.index as usize) {
                raw.push(RawCapture {
                    byte_start: range.start,
                    byte_end: range.end,
                    kind,
                    order: pattern_order,
                });
            }
        }
    }

    resolve_captures(text, start, end, &raw)
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    #[test]
    fn reparsing_without_edit_metadata_matches_a_fresh_parse() {
        let id = DocumentId::new(1);
        let original = "fn main() { let number = 1; }";
        let updated = "fn main() { let phrase = \"hello\"; }";
        let lang = LanguageId::Rust;
        let expected = SyntaxHighlighter::new().highlight_document_range(
            id,
            2,
            lang,
            updated,
            0,
            updated.len(),
        );

        for with_explicit_empty_edits in [false, true] {
            let mut highlighter = SyntaxHighlighter::new();
            highlighter.reparse(id, 1, lang, original, None).expect("parse original");
            if with_explicit_empty_edits {
                highlighter.reparse_with_edits(id, 2, lang, updated, &[]).expect("parse updated");
            }
            let actual =
                highlighter.highlight_document_range(id, 2, lang, updated, 0, updated.len());
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn selection_ranges_require_the_same_cached_revision_and_language() {
        let mut highlighter = SyntaxHighlighter::new();
        let id = DocumentId::new(4);
        let lang = LanguageId::Rust;
        let text = "fn run() {\r\n    /* 🌍 */ let x = 2 * значение + 3;\r\n}";
        let byte = text.find("значение").expect("identifier");
        assert_eq!(highlighter.selection_ranges(id, 4, lang, byte), None);
        highlighter.reparse(id, 4, lang, text, None).expect("parse");
        let nodes = highlighter.selection_ranges(id, 4, lang, byte).expect("cached");
        let mut inner = nodes.into_iter().rev().map(|range| &text[range]);
        assert_eq!(inner.next(), Some("значение"));
        assert_eq!(inner.next(), Some("2 * значение"));
        assert_eq!(inner.next(), Some("2 * значение + 3"));
        assert_eq!(highlighter.selection_ranges(id, 5, lang, byte), None);
        assert_eq!(highlighter.selection_ranges(id, 4, LanguageId::Go, byte), None);
    }

    #[test]
    fn scopes_use_cached_declarations_and_reject_stale_trees() {
        let mut highlighter = SyntaxHighlighter::new();
        let id = DocumentId::new(7);
        let lang = LanguageId::Rust;
        let text =
            "impl Коробка {\r\n  fn run()\r\n  {\r\n    // if false {\r\n    go();\r\n  }\r\n}\r\n";
        let byte = text.find("go()").expect("call");
        assert_eq!(highlighter.enclosing_scopes(id, 2, lang, byte), None);
        highlighter.reparse(id, 2, lang, text, None).expect("parse");
        let scopes = highlighter.enclosing_scopes(id, 2, lang, byte).expect("cached");
        assert_eq!(scopes.len(), 2);
        assert!(text[scopes[0].clone()].starts_with("impl Коробка"));
        assert!(text[scopes[1].clone()].starts_with("fn run"));
        assert_eq!(highlighter.enclosing_scopes(id, 3, lang, byte), None);
        assert_eq!(highlighter.enclosing_scopes(id, 2, LanguageId::Go, byte), None);
        assert_eq!(highlighter.enclosing_scopes(id, 2, lang, text.len()), Some(Vec::new()));
    }
}
