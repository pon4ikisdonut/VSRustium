//! Align the selected pair once, outside the paint loop. Common lines are
//! anchors; adjacent runs of replacements share rows with gaps for insertions.
use super::source::{Side, Source};
use std::ops::Range;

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
        let approximate = crate::line_diff::align(
            hunk.lines(a),
            hunk.lines(b),
            |i| source.line(i),
            |i| source.line(i),
            MAX_CELLS,
            |left, right, changed| out.push(left, right, changed),
        );
        out.approximate = approximate;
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
}
