//! Fast find & replace supporting case sensitivity, whole-word, and regex.

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use vsr_core::Range;

use crate::buffer::TextBuffer;
use crate::error::Result;
use crate::history::EditOp;

mod index;
pub use index::FindIndex;

/// Options controlling find and replace behavior.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FindOptions {
    /// Search pattern or literal text.
    pub query: String,
    /// Match exact letter case when `true`.
    pub case_sensitive: bool,
    /// Match only at word boundaries (`\b`) when `true`.
    pub whole_word: bool,
    /// Interpret `query` as a regular expression when `true`.
    pub use_regex: bool,
}

/// A single match returned by [`FindEngine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindMatch {
    /// Start UTF-8 byte offset in the buffer.
    pub byte_start: usize,
    /// Exclusive end UTF-8 byte offset in the buffer.
    pub byte_end: usize,
    /// Start character index in the buffer.
    pub char_start: usize,
    /// Exclusive end character index in the buffer.
    pub char_end: usize,
    /// Line/character range in the buffer.
    pub range: Range,
}

/// Stateless regex-backed find and replace engine.
pub struct FindEngine;

impl FindEngine {
    /// Compiles `options` into a [`Regex`].
    pub fn compile(options: &FindOptions) -> Result<Option<Regex>> {
        if options.query.is_empty() {
            return Ok(None);
        }
        let mut pattern =
            if options.use_regex { options.query.clone() } else { regex::escape(&options.query) };
        if options.whole_word {
            pattern = format!(r"\b(?:{pattern})\b");
        }
        let re = RegexBuilder::new(&pattern)
            .case_insensitive(!options.case_sensitive)
            .multi_line(true)
            .build()?;
        Ok(Some(re))
    }

    /// Finds all non-overlapping matches in `buffer`.
    pub fn find_all(buffer: &TextBuffer, options: &FindOptions) -> Result<Vec<FindMatch>> {
        let Some(re) = Self::compile(options)? else {
            return Ok(Vec::new());
        };
        let text = buffer.text();
        Ok(re.find_iter(&text).map(|hit| Self::resolve(buffer, hit)).collect())
    }

    fn resolve(buffer: &TextBuffer, hit: regex::Match<'_>) -> FindMatch {
        let char_start = buffer.byte_to_char(hit.start());
        let char_end = buffer.byte_to_char(hit.end());
        FindMatch {
            byte_start: hit.start(),
            byte_end: hit.end(),
            char_start,
            char_end,
            range: buffer.char_range_to_range(char_start, char_end),
        }
    }

    fn search_start(buffer: &TextBuffer, from_char: usize) -> usize {
        // Preserve the distinction between EOF (which can match) and past EOF.
        if from_char > buffer.len_chars() {
            usize::MAX
        } else {
            buffer.char_to_byte(from_char)
        }
    }

    /// Finds the next match whose start is at or after `from_char`.
    pub fn find_next(
        buffer: &TextBuffer,
        options: &FindOptions,
        from_char: usize,
        wrap: bool,
    ) -> Result<Option<FindMatch>> {
        let Some(re) = Self::compile(options)? else { return Ok(None) };
        let text = buffer.text();
        let start = Self::search_start(buffer, from_char);
        let mut first = None;
        // A search starting inside a match must not create overlapping matches.
        for hit in re.find_iter(&text) {
            if hit.start() >= start {
                return Ok(Some(Self::resolve(buffer, hit)));
            }
            if wrap {
                first.get_or_insert(hit);
            }
        }
        Ok(first.map(|hit| Self::resolve(buffer, hit)))
    }

    /// Finds the previous match whose start is strictly before `from_char`.
    pub fn find_prev(
        buffer: &TextBuffer,
        options: &FindOptions,
        from_char: usize,
        wrap: bool,
    ) -> Result<Option<FindMatch>> {
        let Some(re) = Self::compile(options)? else { return Ok(None) };
        let text = buffer.text();
        let start = Self::search_start(buffer, from_char);
        let mut matches = re.find_iter(&text);
        let mut result = None;
        while let Some(hit) = matches.next() {
            if hit.start() >= start {
                if wrap && result.is_none() {
                    result = matches.last().or(Some(hit));
                }
                break;
            }
            result = Some(hit);
        }
        Ok(result.map(|hit| Self::resolve(buffer, hit)))
    }

    /// Builds a single replacement op for `found_match`.
    ///
    /// When `options.use_regex` is `true`, expands regex capture groups (e.g. `$1`).
    pub fn build_replace_one_op(
        buffer: &TextBuffer,
        options: &FindOptions,
        found_match: &FindMatch,
        replacement: &str,
    ) -> Result<Option<EditOp>> {
        let Some(re) = Self::compile(options)? else {
            return Ok(None);
        };
        // A slice changes anchor and word-boundary semantics, and a cached
        // result may no longer point to the same match after an edit.
        let text = buffer.text();
        let start = found_match.byte_start;
        if !text.is_char_boundary(start) {
            return Ok(None);
        }
        let Some(caps) = re.captures_at(&text, start) else {
            return Ok(None);
        };
        let Some(hit) = caps.get(0) else {
            return Ok(None);
        };
        if hit.start() != start
            || hit.end() != found_match.byte_end
            || buffer.byte_to_char(start) != found_match.char_start
            || buffer.byte_to_char(hit.end()) != found_match.char_end
        {
            return Ok(None);
        }
        let old_text = hit.as_str();
        let new_text = if options.use_regex {
            let mut expanded = String::new();
            caps.expand(replacement, &mut expanded);
            expanded
        } else {
            replacement.to_string()
        };
        Ok(Some(EditOp::new(found_match.char_start, old_text, new_text)))
    }

    /// Builds reverse-ordered edit ops replacing every match as one undoable transaction.
    ///
    /// Returns `(ops, match_count)`.
    pub fn build_replace_all_ops(
        buffer: &TextBuffer,
        options: &FindOptions,
        replacement: &str,
    ) -> Result<(Vec<EditOp>, usize)> {
        let Some(re) = Self::compile(options)? else {
            return Ok((Vec::new(), 0));
        };
        let text = buffer.text();
        let mut raw_ops: Vec<(usize, String, String)> = Vec::new();
        for caps in re.captures_iter(&text) {
            let Some(m) = caps.get(0) else {
                continue;
            };
            let char_start = buffer.byte_to_char(m.start());
            let old_text = m.as_str().to_string();
            let new_text = if options.use_regex {
                let mut expanded = String::new();
                caps.expand(replacement, &mut expanded);
                expanded
            } else {
                replacement.to_string()
            };
            raw_ops.push((char_start, old_text, new_text));
        }

        let count = raw_ops.len();
        // Reverse order so applying sequentially keeps earlier offsets valid.
        let ops = raw_ops
            .into_iter()
            .rev()
            .map(|(start, old_text, new_text)| EditOp::new(start, old_text, new_text))
            .collect();
        Ok((ops, count))
    }
}
