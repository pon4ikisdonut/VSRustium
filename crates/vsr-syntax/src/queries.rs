//! Built-in Tree-sitter language grammars and highlight queries.

use tree_sitter::{Language, Query};
use vsr_core::LanguageId;

use crate::error::{Result, SyntaxError};
use crate::token::HighlightKind;

/// Compiled Tree-sitter grammar and its capture-mapped highlight query.
pub struct CompiledGrammar {
    pub language: Language,
    pub query: Query,
    pub capture_kinds: Vec<HighlightKind>,
}

/// Returns the Tree-sitter [`Language`] and highlight query source for supported languages.
pub fn grammar_spec(lang: LanguageId) -> Option<(Language, &'static str)> {
    match lang {
        LanguageId::Rust => {
            Some((tree_sitter_rust::LANGUAGE.into(), tree_sitter_rust::HIGHLIGHTS_QUERY))
        }
        LanguageId::JavaScript | LanguageId::Jsx => {
            Some((tree_sitter_javascript::LANGUAGE.into(), tree_sitter_javascript::HIGHLIGHT_QUERY))
        }
        LanguageId::TypeScript => Some((
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            tree_sitter_typescript::HIGHLIGHTS_QUERY,
        )),
        LanguageId::Tsx => Some((
            tree_sitter_typescript::LANGUAGE_TSX.into(),
            tree_sitter_typescript::HIGHLIGHTS_QUERY,
        )),
        LanguageId::Json | LanguageId::Jsonc => {
            Some((tree_sitter_json::LANGUAGE.into(), tree_sitter_json::HIGHLIGHTS_QUERY))
        }
        LanguageId::Python => {
            Some((tree_sitter_python::LANGUAGE.into(), tree_sitter_python::HIGHLIGHTS_QUERY))
        }
        LanguageId::Html => {
            Some((tree_sitter_html::LANGUAGE.into(), tree_sitter_html::HIGHLIGHTS_QUERY))
        }
        LanguageId::Css => {
            Some((tree_sitter_css::LANGUAGE.into(), tree_sitter_css::HIGHLIGHTS_QUERY))
        }
        LanguageId::Toml => {
            Some((tree_sitter_toml_ng::LANGUAGE.into(), tree_sitter_toml_ng::HIGHLIGHTS_QUERY))
        }
        LanguageId::Go => Some((tree_sitter_go::LANGUAGE.into(), tree_sitter_go::HIGHLIGHTS_QUERY)),
        LanguageId::C => Some((tree_sitter_c::LANGUAGE.into(), tree_sitter_c::HIGHLIGHT_QUERY)),
        LanguageId::Cpp
        | LanguageId::Yaml
        | LanguageId::Markdown
        | LanguageId::Shell
        | LanguageId::Sql
        | LanguageId::PlainText => None,
    }
}

/// Compiles the Tree-sitter grammar and query for `lang`, returning `Ok(None)`
/// if `lang` uses the lexical fallback highlighter.
pub fn compile_grammar(lang: LanguageId) -> Result<Option<CompiledGrammar>> {
    let Some((language, query_src)) = grammar_spec(lang) else {
        return Ok(None);
    };
    let query = Query::new(&language, query_src).map_err(|err| SyntaxError::QueryCompile {
        language: lang.display_name(),
        message: err.to_string(),
    })?;
    let capture_kinds =
        query.capture_names().iter().map(|name| HighlightKind::from_capture_name(name)).collect();

    Ok(Some(CompiledGrammar { language, query, capture_kinds }))
}
