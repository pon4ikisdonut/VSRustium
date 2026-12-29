//! Bounded literal occurrence selection. Search the rope directly, preserving
//! each already selected range even if an earlier match overlaps that range.
use super::{Cursor, EditorDocument, EditorError, Result, LIMIT, TOO_MANY};
use crate::buffer::TextBuffer;
use crate::cursor::{is_word_char, word_range_at};
use crate::find::{FindIndex, FindMatch};
use std::ops::Range;

const MAX_PATTERN: usize = 64 * 1024;
const MAX_DOCUMENT: usize = 16 * 1024 * 1024;
const INVALID: EditorError = EditorError::LineAction("Select complete, non-overlapping ranges.");
const TOO_LONG: EditorError = EditorError::LineAction("Select at most 65,536 characters.");

fn boundary(buffer: &TextBuffer, at: usize) -> bool {
    at <= buffer.len_chars()
        && !(at > 0 && buffer.char_at(at - 1) == Some('\r') && buffer.char_at(at) == Some('\n'))
}

impl EditorDocument {
    /// Resolve at most one cursor set from the current Find index. The UI
    /// checks the active version before passing a cached index here.
    pub fn select_index_matches(&mut self, index: &FindIndex) -> Result<bool> {
        if index.len() > LIMIT {
            return Err(TOO_MANY);
        }
        let hits = (0..index.len())
            .map(|i| index.get(&self.buffer, i).ok_or(INVALID))
            .collect::<Result<Vec<_>>>()?;
        self.select_find_matches(&hits)
    }

    /// Select the visible Find query's matches. The widget owns the version
    /// check. Validate the entire result before changing any selection.
    pub fn select_find_matches(&mut self, matches: &[FindMatch]) -> Result<bool> {
        if matches.is_empty() {
            return Ok(false);
        }
        if matches.len() > LIMIT {
            return Err(TOO_MANY);
        }
        let mut next = Vec::with_capacity(matches.len());
        let b = &self.buffer;
        for m in matches {
            let (start, end) = (m.char_start, m.char_end);
            let hit = Cursor::selection(start, end);
            if start > end
                || !boundary(b, start)
                || !boundary(b, end)
                || (m.byte_start, m.byte_end) != (b.char_to_byte(start), b.char_to_byte(end))
                || m.range != b.char_range_to_range(start, end)
                || next
                    .last()
                    .is_some_and(|prev: &Cursor| prev.end() > start || prev.overlaps(&hit))
            {
                return Err(INVALID);
            }
            next.push(hit);
        }
        self.commit_cursors(next)?;
        Ok(true)
    }

    /// Select every exact occurrence of the selection. With a single empty
    /// caret, use whole identifier words. Never discard an unrelated cursor.
    pub fn select_all_occurrences(&mut self) -> Result<bool> {
        let Some(mut seed) = self.cursors.first().copied() else { return Ok(false) };
        if self.cursors.len() > LIMIT {
            return Err(TOO_MANY);
        }
        if self.buffer.len_bytes() > MAX_DOCUMENT {
            return Err(EditorError::LineAction(
                "Select All Occurrences supports files up to 16 MiB.",
            ));
        }
        let whole_word = seed.is_collapsed();
        if whole_word {
            if self.cursors.len() > 1 {
                return Err(EditorError::LineAction(
                    "Start from one caret or select the same text at each cursor.",
                ));
            }
            let Some(word) = word_under_caret(&self.buffer, seed.head)? else { return Ok(false) };
            seed = word;
        }
        let literal = Literal::new(&self.buffer, seed, whole_word)?;
        let mut start = 0;
        let mut next = Vec::new();
        // Search the gaps between known occurrences. "aa" in "aaa" must
        // keep the last two characters selected when that is where we began.
        for cursor in std::iter::once(&seed).chain(self.cursors.iter().skip(1)) {
            if cursor.start() < start || !literal.matches_selection(&self.buffer, *cursor) {
                return Err(EditorError::LineAction("Select the same text at each cursor."));
            }
            literal.fill(&self.buffer, start..cursor.start(), &mut next)?;
            if next.len() == LIMIT {
                return Err(TOO_MANY);
            }
            next.push(*cursor);
            start = cursor.end();
        }
        literal.fill(&self.buffer, start..self.buffer.len_chars(), &mut next)?;
        self.commit_cursors(next)
    }

    /// Select the next occurrence of the last selection, wrapping at EOF.
    pub fn add_next_occurrence(&mut self) -> bool {
        self.try_add_next_occurrence().unwrap_or(false)
    }

    /// As above, reporting selection limits to the command dispatcher.
    pub fn try_add_next_occurrence(&mut self) -> Result<bool> {
        let Some(last) = self.cursors.last().copied() else { return Ok(false) };
        if self.cursors.len() > LIMIT {
            return Err(TOO_MANY);
        }
        let mut next = self.cursors.clone();
        if last.is_collapsed() {
            let (s, e) = word_range_at(&self.buffer, last.head);
            if s == e {
                return Ok(false);
            }
            next.pop();
            next.push(Cursor::selection(s, e));
            return self.commit_cursors(next);
        }
        let literal = Literal::new(&self.buffer, last, false)?;
        let mut start = 0;
        let gaps = self.cursors.iter().map(|cursor| {
            let gap = start..cursor.start();
            start = cursor.end();
            gap
        });
        let found =
            std::iter::once(last.end()..self.buffer.len_chars()).chain(gaps).find_map(|gap| {
                literal.hits(&self.buffer, gap).find(|candidate| {
                    let i = self.cursors.partition_point(|c| c.end() < candidate.start());
                    !self.cursors[i..]
                        .iter()
                        .take_while(|c| c.start() <= candidate.end())
                        .any(|c| c.overlaps(candidate))
                })
            });
        let Some(hit) = found else {
            return Ok(false);
        };
        next.push(hit);
        self.commit_cursors(next)
    }
}

fn word_under_caret(b: &TextBuffer, head: usize) -> Result<Option<Cursor>> {
    if head > b.len_chars() {
        return Err(INVALID);
    }
    let mut before = b.rope().chars_at(head);
    let mut start = head;
    while before.prev().is_some_and(is_word_char) {
        start -= 1;
        if head - start > MAX_PATTERN {
            return Err(TOO_LONG);
        }
    }
    let mut end = head;
    for _ in b.rope().chars_at(head).take_while(|&ch| is_word_char(ch)) {
        end += 1;
        if end - start > MAX_PATTERN {
            return Err(TOO_LONG);
        }
    }
    Ok((start < end).then(|| Cursor::selection(start, end)))
}

struct Literal {
    text: Vec<char>,
    // KMP fallback lengths span rope chunks. Space depends on the selected
    // text, never on the number of occurrences or the size of the document.
    prefix: Vec<usize>,
    whole_word: bool,
    reversed: bool,
}

impl Literal {
    fn new(b: &TextBuffer, seed: Cursor, whole_word: bool) -> Result<Self> {
        if seed.len_chars() > MAX_PATTERN {
            return Err(TOO_LONG);
        }
        if seed.is_collapsed() || !boundary(b, seed.start()) || !boundary(b, seed.end()) {
            return Err(INVALID);
        }
        let text: Vec<_> = b.rope().slice(seed.start()..seed.end()).chars().collect();
        let mut prefix = vec![0; text.len()];
        for i in 1..text.len() {
            let mut k = prefix[i - 1];
            while k > 0 && text[i] != text[k] {
                k = prefix[k - 1];
            }
            prefix[i] = k + usize::from(text[i] == text[k]);
        }
        Ok(Self { text, prefix, whole_word, reversed: seed.is_reversed() })
    }

    fn matches_selection(&self, b: &TextBuffer, c: Cursor) -> bool {
        c.len_chars() == self.text.len()
            && boundary(b, c.start())
            && boundary(b, c.end())
            && b.rope().slice(c.start()..c.end()).chars().eq(self.text.iter().copied())
    }

    fn fill(&self, b: &TextBuffer, gap: Range<usize>, next: &mut Vec<Cursor>) -> Result<()> {
        for hit in self.hits(b, gap) {
            if next.len() == LIMIT {
                return Err(TOO_MANY);
            }
            next.push(hit);
        }
        Ok(())
    }

    fn hits<'a>(
        &'a self,
        b: &'a TextBuffer,
        gap: Range<usize>,
    ) -> impl Iterator<Item = Cursor> + 'a {
        let mut matched = 0;
        let mut prev_word =
            self.whole_word && gap.start > 0 && b.char_at(gap.start - 1).is_some_and(is_word_char);
        let chars = b.rope().chars_at(gap.start.min(b.len_chars()));
        gap.zip(chars).filter_map(move |(idx, ch)| {
            if self.whole_word {
                // Restart only at a word boundary. Avoid a random rope lookup
                // for every character of a long identifier with a common prefix.
                matched = if (matched != 0 || !prev_word) && ch == self.text[matched] {
                    matched + 1
                } else {
                    0
                };
                prev_word = is_word_char(ch);
            } else {
                while matched > 0 && ch != self.text[matched] {
                    matched = self.prefix[matched - 1];
                }
                matched += usize::from(ch == self.text[matched]);
            }
            if matched != self.text.len() {
                return None;
            }
            let end = idx + 1;
            let start = end - matched;
            matched = 0;
            if (self.whole_word && b.char_at(end).is_some_and(is_word_char))
                || (self.text[0] == '\n' && !boundary(b, start))
                || (ch == '\r' && !boundary(b, end))
            {
                if !self.whole_word {
                    matched = self.prefix[self.text.len() - 1]
                }
                return None;
            }
            Some(if self.reversed {
                Cursor::selection(end, start)
            } else {
                Cursor::selection(start, end)
            })
        })
    }
}
