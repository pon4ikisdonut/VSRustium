//! Search a single session's retained grid. Scrollback is a moving viewport,
//! so keep positions relative to the oldest row of one screen revision.

use super::Screen;
use std::collections::VecDeque;
use std::ops::Range;

mod pattern;
#[cfg(test)]
mod tests;

const CELLS_PER_PASS: usize = 16_384;
const MAX_HITS: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Point {
    line: usize,
    col: u16,
}

/// Bounded, case-insensitive search. Use one instance per terminal Find bar.
/// Plain literals stream through KMP. Word/regex modes buffer bounded batches
/// of complete logical lines until the background matcher returns positions.
#[derive(Default)]
pub struct TerminalFind {
    pattern: Option<Box<pattern::Pattern>>,
    worker: pattern::Worker,
    error: Option<&'static str>,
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

    /// Reset navigation and invalidate work in flight, reusing the same worker.
    pub fn set_query(&mut self, query: &str, whole_word: bool, use_regex: bool) {
        let worker = std::mem::take(&mut self.worker);
        *self = if query.is_empty() || !(whole_word || use_regex) {
            Self::new(query)
        } else if query.chars().nth(Self::QUERY_LIMIT).is_some() {
            Self { error: Some("Query too long"), ..Self::default() }
        } else {
            Self {
                pattern: Some(Box::new(pattern::Pattern::new(query, whole_word, use_regex))),
                reveal: true,
                ..Self::default()
            }
        };
        self.worker = worker;
    }

    #[must_use]
    pub fn error(&self) -> Option<&'static str> {
        self.error
    }

    /// Word/regex searches skip whole lines over 8 KiB, never a suffix or
    /// prefix that could produce a false boundary or anchor match.
    #[must_use]
    pub fn skipped_lines(&self) -> bool {
        self.pattern.as_ref().is_some_and(|p| p.skipped)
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
        if self.error.is_some() || (self.needle.is_empty() && self.pattern.is_none()) {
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
            let changed = self.revision.replace(screen.revision).is_some();
            self.hits.clear();
            self.recent.clear();
            self.matched = 0;
            self.next = 0;
            self.limited = false;
            self.done = false;
            self.history = grid.scrollback_len();
            if let Some(pattern) = &mut self.pattern {
                pattern.reset();
                // While output streams in, do not keep copying the first
                // batch just to discard it on every successive frame.
                if changed {
                    return;
                }
            }
        }
        if !self.done {
            let result = self.scan(grid, rows, cols);
            grid.set_scrollback(saved);
            match result {
                Ok(false) => return,
                Err(error) => {
                    self.error = Some(error);
                    self.hits.clear();
                    self.limited = false;
                }
                Ok(true) => {}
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

    fn scan(
        &mut self,
        grid: &mut vt100::Screen,
        rows: u16,
        cols: u16,
    ) -> Result<bool, &'static str> {
        if let Some(pattern) = &mut self.pattern {
            let Some(hits) = pattern.receive()? else { return Ok(false) };
            for (start, end) in hits {
                self.record(start, end);
            }
        }
        let total = self.history + usize::from(rows);
        let stop = (self.next + (CELLS_PER_PASS / usize::from(cols)).max(1)).min(total);
        'scan: while self.next < stop {
            grid.set_scrollback(self.history.saturating_sub(self.next));
            let first = self.next.saturating_sub(self.history) as u16;
            for row in first..rows {
                if self.pattern.as_ref().is_some_and(|p| p.full()) {
                    break 'scan;
                }
                self.line(grid, row, cols);
                self.next += 1;
                if self.next >= stop {
                    break;
                }
            }
        }
        if let Some(pattern) = &mut self.pattern {
            if self.next == total {
                pattern.end_line();
            }
            if pattern.submit(&mut self.worker)? {
                return Ok(false);
            }
        }
        Ok(self.next == total)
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
            for ch in cell.contents().chars() {
                self.feed(ch, col, filled);
            }
        }
        if !screen.row_wrapped(row) {
            if let Some(pattern) = &mut self.pattern {
                pattern.end_line();
            }
            self.matched = 0;
            self.recent.clear();
        }
    }

    fn feed(&mut self, ch: char, col: u16, end: u16) {
        if let Some(pattern) = &mut self.pattern {
            pattern.push(ch, self.next, col, end);
            return;
        }
        for ch in ch.to_lowercase() {
            self.literal(ch, col, end);
        }
    }

    fn literal(&mut self, ch: char, col: u16, end: u16) {
        if self.recent.len() == self.needle.len() {
            self.recent.pop_front();
        }
        self.recent.push_back(Point { line: self.next, col });
        while self.matched > 0 && ch != self.needle[self.matched] {
            self.matched = self.prefix[self.matched - 1];
        }
        self.matched += usize::from(ch == self.needle[self.matched]);
        if self.matched == self.needle.len() {
            self.record(self.recent[0], Point { line: self.next, col: end });
            self.matched = 0;
        }
    }

    fn record(&mut self, start: Point, end: Point) {
        if self.hits.len() == MAX_HITS {
            self.hits.pop_front();
            self.limited = true;
        }
        self.hits.push_back((start, end));
    }
}
