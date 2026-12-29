//! Compact, seekable index for editor Find. Keep character spans in document
//! order. Only navigation and replacement need a full byte/line range.
//!
//! Each record stores the gap after the previous hit and the hit's length as
//! unsigned LEB128. Two bytes suffice for common short, nearby matches. A
//! checkpoint every 64 records bounds the work to seek to an arbitrary row.
use super::{FindEngine, FindMatch, FindOptions, Result, TextBuffer};
use std::ops::Range;

const BLOCK: usize = 64;

#[derive(Clone, Debug)]
struct Checkpoint {
    offset: usize,
    previous_end: usize,
}

/// Matches for a single immutable version of a buffer. Recompute after editing.
#[derive(Clone, Debug, Default)]
pub struct FindIndex {
    checkpoints: Vec<Checkpoint>,
    spans: Vec<u8>,
    count: usize,
}

impl FindEngine {
    /// Build the Find widget's index without allocating a line range for each match.
    pub fn index(buffer: &TextBuffer, options: &FindOptions) -> Result<FindIndex> {
        let Some(re) = Self::compile(options)? else { return Ok(FindIndex::default()) };
        let text = buffer.text();
        Ok(FindIndex::from_spans(&text, 0, re.find_iter(&text).map(|m| m.range())))
    }
}

impl FindIndex {
    pub(super) fn from_spans(
        text: &str,
        base: usize,
        spans: impl Iterator<Item = Range<usize>>,
    ) -> Self {
        let mut result = Self::default();
        let mut previous_byte = 0;
        let mut previous_end = 0;
        for span in spans {
            if result.count.is_multiple_of(BLOCK) {
                result.checkpoints.push(Checkpoint { offset: result.spans.len(), previous_end });
            }
            // The regex iterator guarantees disjoint spans at UTF-8 boundaries.
            // Count each scalar once, including gaps after empty matches.
            let gap = text[previous_byte..span.start].chars().count()
                + if result.count == 0 { base } else { 0 };
            let width = text[span.clone()].chars().count();
            encode(&mut result.spans, gap);
            encode(&mut result.spans, width);
            result.count += 1;
            previous_byte = span.end;
            previous_end += gap + width;
        }
        result
    }

    /// Number of matches, including zero-width regex hits.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether there are no matches.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Heap capacity in bytes, excluding the source buffer and temporary regex state.
    pub fn allocated_bytes(&self) -> usize {
        self.spans.capacity() + self.checkpoints.capacity() * std::mem::size_of::<Checkpoint>()
    }

    fn iter_from_block(&self, block: usize) -> impl Iterator<Item = (usize, Range<usize>)> + '_ {
        let (mut offset, mut end) =
            self.checkpoints.get(block).map_or((0, 0), |it| (it.offset, it.previous_end));
        (block * BLOCK..self.count).map(move |index| {
            let start = end + decode(&self.spans, &mut offset);
            end = start + decode(&self.spans, &mut offset);
            (index, start..end)
        })
    }

    /// Traverse matches ending at or after the given character, including a
    /// possible match spanning the first visible column. Indices stay absolute.
    pub fn iter_from_char(
        &self,
        position: usize,
    ) -> impl Iterator<Item = (usize, Range<usize>)> + '_ {
        let block =
            self.checkpoints.partition_point(|c| c.previous_end < position).saturating_sub(1);
        self.iter_from_block(block).skip_while(move |(_, span)| span.end < position)
    }

    /// First match starting at or after the caret, without wrapping.
    pub fn at_or_after(&self, position: usize) -> Option<(usize, Range<usize>)> {
        self.iter_from_char(position).find(|(_, span)| span.start >= position)
    }

    /// Resolve a single result against the buffer version used for this search.
    pub fn get(&self, buffer: &TextBuffer, index: usize) -> Option<FindMatch> {
        if index >= self.count {
            return None;
        }
        let (_, span) = self.iter_from_block(index / BLOCK).nth(index % BLOCK)?;
        if span.end > buffer.len_chars() {
            return None;
        }
        Some(FindMatch {
            byte_start: buffer.char_to_byte(span.start),
            byte_end: buffer.char_to_byte(span.end),
            char_start: span.start,
            char_end: span.end,
            range: buffer.char_range_to_range(span.start, span.end),
        })
    }
}

fn encode(out: &mut Vec<u8>, mut value: usize) {
    while value >= 128 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

// The index is private, populated exclusively by encode above and never
// deserialized. Reads always start at a checkpoint or a previous record end.
fn decode(data: &[u8], offset: &mut usize) -> usize {
    let mut value = 0;
    let mut shift = 0;
    loop {
        let byte = data[*offset];
        *offset += 1;
        value |= usize::from(byte & 0x7f) << shift;
        if byte < 128 {
            return value;
        }
        shift += 7;
    }
}
