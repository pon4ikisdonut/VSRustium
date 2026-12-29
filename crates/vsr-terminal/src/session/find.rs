//! Search a single session's retained grid. Scrollback is a moving viewport,
//! so keep positions relative to the oldest row of one screen revision.

use super::Screen;
use std::collections::VecDeque;
use std::ops::Range;

#[cfg(test)]
mod tests;

const CELLS_PER_PASS: usize = 16_384;
const MAX_HITS: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Point {
    line: usize,
    col: u16,
}

/// Bounded, case-insensitive literal search. Use one instance per terminal
/// and query. Only positions are retained, never a copy of the output.
#[derive(Default)]
pub struct TerminalFind {
    needle: Vec<char>,
    prefix: Vec<usize>,
    matched: usize,
    recent: VecDeque<Point>,
    revision: Option<u64>,
    dimensions: (u16, u16),
    resized_selection: Option<Point>,
    history: usize,
    next: usize,
    done: bool,
    limited: bool,
    hits: VecDeque<(Point, Point)>,
    current: usize,
    movement: i32,
    reveal: bool,
}

impl TerminalFind {
    /// Limit before lowercase expansion.
    pub const QUERY_LIMIT: usize = 256;

    #[must_use]
    pub fn new(query: &str) -> Self {
        let needle: Vec<_> =
            query.chars().take(Self::QUERY_LIMIT).flat_map(char::to_lowercase).collect();
        // KMP keeps scanning linear even for repetitive output. Only a
        // needle-sized ring of cell positions crosses soft wraps and pages.
        let mut prefix = vec![0; needle.len()];
        for i in 1..needle.len() {
            let mut j = prefix[i - 1];
            while j > 0 && needle[i] != needle[j] {
                j = prefix[j - 1];
            }
            prefix[i] = j + usize::from(needle[i] == needle[j]);
        }
        Self { needle, prefix, reveal: true, ..Self::default() }
    }

    /// Navigation is queued while the first pass is incomplete.
    pub fn step(&mut self, previous: bool) {
        self.movement = self.movement.saturating_add(if previous { -1 } else { 1 });
        self.reveal = true;
    }

    /// One-based selection, retained match count, and whether older matches
    /// were dropped. None means another snapshot is needed.
    #[must_use]
    pub fn progress(&self) -> Option<(usize, usize, bool)> {
        self.done.then(|| ((self.current + 1).min(self.hits.len()), self.hits.len(), self.limited))
    }

    /// Highlight ranges in one visible row of the latest snapshot.
    pub fn highlights(
        &self,
        offset: usize,
        row: u16,
        cols: u16,
    ) -> impl Iterator<Item = (Range<u16>, bool)> + '_ {
        let line = self.history.saturating_sub(offset) + usize::from(row);
        let start = self.hits.partition_point(|(_, end)| end.line < line);
        self.hits
            .range(start..)
            .enumerate()
            .take_while(move |(_, (left, _))| self.done && left.line <= line)
            .map(move |(i, (left, right))| {
                let a = if left.line == line { left.col } else { 0 };
                let b = if right.line == line { right.col } else { cols };
                (a..b, start + i == self.current)
            })
    }

    pub(super) fn update(&mut self, screen: &mut Screen) {
        if self.needle.is_empty() {
            self.done = true;
            return;
        }
        let grid = screen.parser.screen_mut();
        let saved = grid.scrollback();
        let (rows, cols) = grid.size();
        let (rows, cols) = (rows.get(), cols.get());
        let height = usize::from(rows);
        if self.revision != Some(screen.revision) {
            if self.dimensions != (rows, cols) {
                self.dimensions = (rows, cols);
                self.reveal = true;
                if self.done {
                    self.resized_selection = self.hits.get(self.current).map(|hit| hit.0);
                }
            }
            self.revision = Some(screen.revision);
            self.hits.clear();
            self.recent.clear();
            self.matched = 0;
            self.next = 0;
            self.limited = false;
            self.done = false;
            self.history = grid.scrollback_len();
        }
        if !self.done {
            let stop = (self.next + (CELLS_PER_PASS / usize::from(cols)).max(1))
                .min(self.history + height);
            while self.next < stop {
                grid.set_scrollback(self.history.saturating_sub(self.next));
                let first = self.next.saturating_sub(self.history) as u16;
                for row in first..rows {
                    self.line(grid, row, cols);
                    self.next += 1;
                    if self.next >= stop {
                        break;
                    }
                }
            }
            grid.set_scrollback(saved);
            if self.next < self.history + height {
                return;
            }
            self.done = true;
            self.current = self
                .resized_selection
                .take()
                .and_then(|point| self.hits.iter().position(|hit| hit.0 == point))
                .unwrap_or_else(|| self.hits.len().saturating_sub(1));
        }
        if std::mem::take(&mut self.reveal) && !self.hits.is_empty() {
            self.current = (self.current as i64 + i64::from(self.movement))
                .rem_euclid(self.hits.len() as i64) as usize;
            let (start, end) = self.hits[self.current];
            let first = self.history.saturating_sub(saved);
            if start.line < first || end.line >= first + height {
                let target =
                    start.line.saturating_sub(height.saturating_sub(end.line - start.line + 1) / 2);
                grid.set_scrollback(self.history.saturating_sub(target));
            }
        }
        self.movement = 0;
    }

    fn line(&mut self, screen: &vt100::Screen, row: u16, cols: u16) {
        let mut filled = 0;
        for col in 0..cols {
            let Some(cell) = screen.cell(row, col) else { continue };
            if cell.is_wide_continuation() || !cell.has_contents() {
                continue;
            }
            // Count interior gaps, but don't match unused trailing grid cells.
            for gap in filled..col {
                self.feed(' ', gap, gap + 1);
            }
            filled = col.saturating_add(if cell.is_wide() { 2 } else { 1 }).min(cols);
            for ch in cell.contents().chars().flat_map(char::to_lowercase) {
                self.feed(ch, col, filled);
            }
        }
        if !screen.row_wrapped(row) {
            self.matched = 0;
            self.recent.clear();
        }
    }

    fn feed(&mut self, ch: char, col: u16, end: u16) {
        if self.recent.len() == self.needle.len() {
            self.recent.pop_front();
        }
        self.recent.push_back(Point { line: self.next, col });
        while self.matched > 0 && ch != self.needle[self.matched] {
            self.matched = self.prefix[self.matched - 1];
        }
        self.matched += usize::from(ch == self.needle[self.matched]);
        if self.matched == self.needle.len() {
            if self.hits.len() == MAX_HITS {
                self.hits.pop_front();
                self.limited = true;
            }
            self.hits.push_back((self.recent[0], Point { line: self.next, col: end }));
            self.matched = 0;
        }
    }
}
