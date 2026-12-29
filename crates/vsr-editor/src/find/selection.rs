//! Search a bounded window without treating its edges as document boundaries.
use std::ops::Range;

use regex_automata::{meta::Regex, util::syntax, Input, PatternID};

use super::replacement::{Batch, Budget, Template};
use super::{FindEngine, FindIndex, FindMatch, FindOptions, Result, TextBuffer};
use crate::{Cursor, EditGroup, EditorDocument, EditorError};

/// Keep synchronous replace work bounded even for small selections in huge files.
pub const MAX_SELECTION_BYTES: usize = 512 * 1024;

struct Window {
    text: String,
    chars_before: usize,
    bytes_before: usize,
    span: Range<usize>,
    re: Regex,
}

fn boundary(text: &str, at: usize) -> bool {
    text.is_char_boundary(at) && !(at > 0 && text.as_bytes().get(at - 1..=at) == Some(b"\r\n"))
}

impl Window {
    fn new(buffer: &TextBuffer, options: &FindOptions, scope: Range<usize>) -> Result<Self> {
        if scope.is_empty() || scope.end > buffer.len_chars() {
            return Err(EditorError::OutOfBounds("Select a nonempty range.".into()));
        }
        let start = buffer.char_to_byte(scope.start);
        let end = buffer.char_to_byte(scope.end);
        if end - start > MAX_SELECTION_BYTES {
            return Err(EditorError::OutOfBounds("Select at most 512 KiB.".into()));
        }
        // Look-around sees adjacent scalars, including a complete CRLF.
        // Input::span limits consumption even for a greedy expression.
        let chars_before = scope.start.saturating_sub(2);
        let bytes_before = buffer.char_to_byte(chars_before);
        let text = buffer.slice_chars(chars_before, scope.end.saturating_add(2));
        let span = start - bytes_before..end - bytes_before;
        if !boundary(&text, span.start) || !boundary(&text, span.end) {
            return Err(EditorError::OutOfBounds("Selection splits a CRLF.".into()));
        }
        let re = Regex::builder()
            .syntax(
                syntax::Config::new()
                    .case_insensitive(!options.case_sensitive)
                    .multi_line(true)
                    .crlf(true),
            )
            .build(&FindEngine::pattern(options))
            .map_err(|e| regex::Error::Syntax(e.to_string()))?;
        Ok(Self { text, chars_before, bytes_before, span, re })
    }

    fn hits(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.re.find_iter(Input::new(&self.text).span(self.span.clone())).filter_map(|m| {
            // A full-line selection ending at column zero must not insert
            // a prefix on the next, unselected line.
            if m.start() == self.span.end
                && m.start() < self.text.len()
                && self.text[..m.start()].ends_with(['\n', '\r'])
            {
                return None;
            }
            (boundary(&self.text, m.start()) && boundary(&self.text, m.end()))
                .then_some(m.start()..m.end())
        })
    }
}

impl FindEngine {
    /// Index only matches contained in an absolute Unicode scalar range.
    pub fn index_in_selection(
        buffer: &TextBuffer,
        options: &FindOptions,
        scope: Range<usize>,
    ) -> Result<FindIndex> {
        if options.query.is_empty() {
            return Ok(FindIndex::default());
        }
        let window = Window::new(buffer, options, scope)?;
        Ok(FindIndex::from_spans(&window.text, window.chars_before, window.hits()))
    }
}

impl EditorDocument {
    /// Replace the given exact match, or all scoped matches, as one undoable edit.
    pub fn replace_in_selection(
        &mut self,
        options: &FindOptions,
        scope: Range<usize>,
        current: Option<&FindMatch>,
        replacement: &str,
    ) -> Result<usize> {
        if options.query.is_empty() {
            return Ok(0);
        }
        let window = Window::new(&self.buffer, options, scope.clone())?;
        let template = Template::with_groups(
            window.re.group_info().pattern_names(PatternID::ZERO),
            options.use_regex,
            replacement,
        )?;
        let mut budget = Budget::default();
        let mut batch = Batch::from_char(window.chars_before);
        let mut caps = window.re.create_captures();
        let mut out = String::new();
        for hit in window.hits() {
            if let Some(target) = current {
                if target.byte_start != hit.start + window.bytes_before
                    || target.byte_end != hit.end + window.bytes_before
                    || self.buffer.byte_to_char(target.byte_start) != target.char_start
                    || self.buffer.byte_to_char(target.byte_end) != target.char_end
                {
                    continue;
                }
            }
            if template.needs_groups() {
                window
                    .re
                    .captures(Input::new(&window.text).span(hit.start..window.span.end), &mut caps);
                if !caps.get_match().is_some_and(|m| m.start() == hit.start && m.end() == hit.end) {
                    return Err(EditorError::OutOfBounds("Find captures changed.".into()));
                }
            }
            let value = template.expand_with(
                |i| caps.get_group(i).map(|s| &window.text[s.start..s.end]),
                &mut out,
                &mut budget,
            )?;
            batch.push(&window.text, hit, value, &mut budget)?;
            if current.is_some() {
                break;
            }
        }
        let (ops, count) = batch.finish();
        if let Some(first) = ops.last() {
            let caret = if current.is_some() {
                first.start_char + first.new_text.chars().count()
            } else {
                scope.start
            };
            self.apply_ops(ops, vec![Cursor::collapsed(caret)], EditGroup::Replace);
        }
        Ok(count)
    }
}
