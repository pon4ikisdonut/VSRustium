//! Preflight a replacement before the first change to the rope. A small
//! expression such as $1$1 can copy a capture as large as the whole file.
//! The undo record, incremental parser and LSP journal also cost per edit.

use std::{borrow::Cow, collections::HashMap};

use regex::{Captures, Regex};

use super::{EditOp, Result};
use crate::EditorError::ReplacementLimit;

const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_EDITS: usize = 65_536;
const MAX_TEMPLATE: usize = 65_536;
const MAX_REFERENCES: usize = 8 * 1024 * 1024;
const MERGE_BYTES: usize = 256 * 1024;

pub(super) struct Budget {
    bytes: usize,
    references: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self { bytes: MAX_BYTES, references: MAX_REFERENCES }
    }
}

impl Budget {
    pub(super) fn charge(&mut self, n: usize) -> Result<()> {
        self.bytes = self
            .bytes
            .checked_sub(n)
            .ok_or(ReplacementLimit("64 MiB of removed and inserted text per command"))?;
        Ok(())
    }
}

/// Parse once with the interpolator used by regex itself. Its callback records
/// where to splice each capture into the literal text, without copying it yet.
pub(super) struct Template<'a> {
    literal: Cow<'a, str>,
    slots: Vec<(usize, usize)>,
}

impl<'a> Template<'a> {
    pub(super) fn needs_groups(&self) -> bool {
        !self.slots.is_empty()
    }

    pub(super) fn new(re: &Regex, regex: bool, value: &'a str) -> Result<Self> {
        Self::with_groups(re.capture_names(), regex, value)
    }

    pub(super) fn with_groups<'n>(
        groups: impl Iterator<Item = Option<&'n str>>,
        regex: bool,
        value: &'a str,
    ) -> Result<Self> {
        if !regex || !value.contains('$') {
            return Ok(Self { literal: Cow::Borrowed(value), slots: Vec::new() });
        }
        if value.len() > MAX_TEMPLATE {
            return Err(ReplacementLimit("64 KiB for a regex template containing $"));
        }
        let mut names = HashMap::new();
        let mut count = 0;
        for (i, name) in groups.enumerate() {
            if let Some(name) = name {
                names.insert(name, i);
            }
            count += 1;
        }
        let mut literal = String::new();
        let mut slots = Vec::new();
        regex_automata::util::interpolate::string(
            value,
            |i, out| {
                if i < count {
                    slots.push((out.len(), i));
                }
            },
            |name| names.get(name).copied(),
            &mut literal,
        );
        Ok(Self { literal: Cow::Owned(literal), slots })
    }

    pub(super) fn expand<'s>(
        &'s self,
        caps: &Captures<'_>,
        out: &'s mut String,
        budget: &mut Budget,
    ) -> Result<&'s str> {
        self.expand_with(|group| caps.get(group).map(|m| m.as_str()), out, budget)
    }

    pub(super) fn expand_with<'s, 'h>(
        &'s self,
        group_text: impl Fn(usize) -> Option<&'h str>,
        out: &'s mut String,
        budget: &mut Budget,
    ) -> Result<&'s str> {
        budget.charge(self.literal.len())?;
        if self.slots.is_empty() {
            return Ok(&self.literal);
        }
        budget.references = budget
            .references
            .checked_sub(self.slots.len())
            .ok_or(ReplacementLimit("8,388,608 capture references per command"))?;
        // Check the whole match before allocating even the first large copy.
        for &(_, group) in &self.slots {
            if let Some(hit) = group_text(group) {
                budget.charge(hit.len())?;
            }
        }
        out.clear();
        let mut cursor = 0;
        for &(at, group) in &self.slots {
            out.push_str(&self.literal[cursor..at]);
            cursor = at;
            if let Some(hit) = group_text(group) {
                out.push_str(hit);
            }
        }
        out.push_str(&self.literal[cursor..]);
        Ok(out)
    }

    pub(super) fn plan(&self, re: &Regex, text: &str) -> Result<(Vec<EditOp>, usize)> {
        let mut batch = Batch::default();
        let mut budget = Budget::default();
        if self.slots.is_empty() {
            for hit in re.find_iter(text) {
                budget.charge(self.literal.len())?;
                batch.push(text, hit.range(), &self.literal, &mut budget)?;
            }
        } else {
            let mut out = String::new();
            for caps in re.captures_iter(text) {
                let Some(hit) = caps.get(0) else { continue };
                let replacement = self.expand(&caps, &mut out, &mut budget)?;
                batch.push(text, hit.range(), replacement, &mut budget)?;
            }
        }
        Ok(batch.finish())
    }
}

#[derive(Default)]
pub(super) struct Batch {
    ops: Vec<EditOp>,
    count: usize,
    byte_end: usize,
    char_end: usize,
    previous: Merge,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Merge {
    #[default]
    Separate,
    WithinRow,
    AcrossRows,
}

fn single_row(text: &str) -> bool {
    !text.contains(['\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'])
}

impl Batch {
    pub(super) fn from_char(char_end: usize) -> Self {
        Self { char_end, ..Self::default() }
    }

    pub(super) fn finish(mut self) -> (Vec<EditOp>, usize) {
        self.ops.reverse();
        (self.ops, self.count)
    }

    pub(super) fn push(
        &mut self,
        text: &str,
        hit: std::ops::Range<usize>,
        new: &str,
        budget: &mut Budget,
    ) -> Result<()> {
        let old = &text[hit.clone()];
        budget.charge(old.len())?;
        let gap = &text[self.byte_end..hit.start];
        let start = self.char_end + gap.chars().count();
        // A nonempty string replaced with nonempty text without line breaks
        // cannot join or split CRLF. Such edits may span several rows as long
        // as all intervening bytes are copied verbatim. Keep row-changing
        // edits separate so breakpoint movement is recorded at the right row.
        let merge = if !single_row(old) || !single_row(new) {
            Merge::Separate
        } else if old.is_empty() || new.is_empty() {
            Merge::WithinRow
        } else {
            Merge::AcrossRows
        };
        let join = merge != Merge::Separate
            && self.previous == merge
            && gap.len() <= 16
            && (merge == Merge::AcrossRows || single_row(gap))
            && gap.len() * 2 <= budget.bytes;
        if let Some(last) = self
            .ops
            .last_mut()
            .filter(|op| join && op.old_text.len() + op.new_text.len() < MERGE_BYTES)
        {
            budget.charge(gap.len() * 2)?;
            last.old_text.push_str(gap);
            last.old_text.push_str(old);
            last.new_text.push_str(gap);
            last.new_text.push_str(new);
        } else {
            if self.ops.len() == MAX_EDITS {
                return Err(ReplacementLimit("65,536 separate edits per command"));
            }
            self.ops.push(EditOp::new(start, old, new));
        }
        self.previous = merge;
        self.count += 1;
        self.byte_end = hit.end;
        self.char_end = start + old.chars().count();
        Ok(())
    }
}
