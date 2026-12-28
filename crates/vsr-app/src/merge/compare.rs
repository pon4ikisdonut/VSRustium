//! Align the selected pair once, outside the paint loop. Common lines are
//! anchors; adjacent runs of replacements share rows with gaps for insertions.
use super::source::{Side, Source};
use std::{collections::HashMap, ops::Range};

const MAX_CELLS: usize = 256 * 1024;
const CONTEXT: usize = 3;

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) enum Pair {
    #[default]
    Both,
    BaseCurrent,
    BaseIncoming,
}

impl Pair {
    pub fn sides(self) -> [Side; 2] {
        match self {
            Self::Both => [Side::Current, Side::Incoming],
            Self::BaseCurrent => [Side::Base, Side::Current],
            Self::BaseIncoming => [Side::Base, Side::Incoming],
        }
    }
}

struct Block {
    first: usize,
    left: Range<usize>,
    right: Range<usize>,
    changed: bool,
}

#[derive(Default)]
pub(super) struct Comparison {
    blocks: Vec<Block>,
    pub pair: Pair,
    pub rows: usize,
    pub approximate: bool,
    pub reveal: Option<usize>,
}

impl Comparison {
    pub fn new(source: &Source, index: usize, pair: Pair) -> Self {
        let hunk = source.hunks[index];
        let [a, b] = pair.sides();
        let mut out = Self { pair, ..Self::default() };
        let before = index.checked_sub(1).map_or(0, |i| source.hunks[i].tail + 1);
        let after = source.hunks.get(index + 1).map_or(source.rows.document_lines, |h| h.head);
        let top = before.max(hunk.head.saturating_sub(CONTEXT))..hunk.head;
        let bottom = hunk.tail + 1..after.min(hunk.tail + 1 + CONTEXT);
        out.push(top.clone(), top, false);
        out.align(source, hunk.lines(a), hunk.lines(b));
        out.push(bottom.clone(), bottom, false);
        out.reveal = out.blocks.iter().find(|block| block.changed).map(|block| block.first);
        out
    }

    fn push(&mut self, left: Range<usize>, right: Range<usize>, changed: bool) {
        let len = left.len().max(right.len());
        if len != 0 {
            self.blocks.push(Block { first: self.rows, left, right, changed });
            self.rows += len;
        }
    }

    pub fn row(&self, i: usize) -> ([Option<usize>; 2], bool) {
        let block = &self.blocks[self.blocks.partition_point(|b| b.first <= i) - 1];
        let line = |range: &Range<usize>| {
            let index = range.start + (i - block.first);
            (index < range.end).then_some(index)
        };
        ([line(&block.left), line(&block.right)], block.changed)
    }

    fn align(&mut self, source: &Source, mut a: Range<usize>, mut b: Range<usize>) {
        let (left, right) = (a.clone(), b.clone());
        while !a.is_empty() && !b.is_empty() && source.line(a.start) == source.line(b.start) {
            a.start += 1;
            b.start += 1;
        }
        self.push(left.start..a.start, right.start..b.start, false);
        while !a.is_empty() && !b.is_empty() && source.line(a.end - 1) == source.line(b.end - 1) {
            a.end -= 1;
            b.end -= 1;
        }
        let suffix = (a.end..left.end, b.end..right.end);
        if !a.is_empty() && !b.is_empty() {
            let cols = b.len() + 1;
            if (a.len() + 1).saturating_mul(cols) <= MAX_CELLS {
                // Intern once so a very long source line is never compared in
                // every cell of the longest-common-subsequence table.
                let mut ids = HashMap::new();
                let mut tokens = |lines: Range<usize>| {
                    lines
                        .map(|n| {
                            let id = ids.len();
                            *ids.entry(source.line(n)).or_insert(id)
                        })
                        .collect::<Vec<_>>()
                };
                let x = tokens(a.clone());
                let y = tokens(b.clone());
                let mut lengths = vec![0u32; (x.len() + 1) * cols];
                for i in (0..x.len()).rev() {
                    for j in (0..y.len()).rev() {
                        let p = i * cols + j;
                        lengths[p] = if x[i] == y[j] {
                            1 + lengths[p + cols + 1]
                        } else {
                            lengths[p + cols].max(lengths[p + 1])
                        };
                    }
                }
                let (mut i, mut j) = (0, 0);
                let (start_a, start_b) = (a.start, b.start);
                while i < x.len() && j < y.len() {
                    let p = i * cols + j;
                    if x[i] == y[j] {
                        self.push(a.start..start_a + i, b.start..start_b + j, true);
                        let first = i;
                        while i < x.len() && j < y.len() && x[i] == y[j] {
                            i += 1;
                            j += 1;
                        }
                        a.start = start_a + i;
                        b.start = start_b + j;
                        self.push(
                            a.start - (i - first)..a.start,
                            b.start - (i - first)..b.start,
                            false,
                        );
                    } else if lengths[p + cols] >= lengths[p + 1] {
                        i += 1;
                    } else {
                        j += 1;
                    }
                }
            } else {
                // Keep a compact linear fallback even for million-line deletions.
                self.approximate = true;
            }
        }
        self.push(a, b, true);
        self.push(suffix.0, suffix.1, false);
    }
}
