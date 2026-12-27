//! Source markers follow document lines. A text transaction records only its
//! structural edits and any markers that lost their line, not entire snapshots.
use crate::history::PendingSyntaxEdit;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Breakpoint {
    Line,
    Condition(String),
    HitCount(NonZeroU32),
    Log(String),
}

/// One marker per zero-based line. Clones share their entries until an edit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Breakpoints(Arc<BTreeMap<usize, Breakpoint>>);

impl Breakpoints {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn contains(&self, line: &usize) -> bool {
        self.0.contains_key(line)
    }

    pub fn get(&self, line: usize) -> Option<&Breakpoint> {
        self.0.get(&line)
    }

    pub fn iter(&self) -> std::collections::btree_map::Keys<'_, usize, Breakpoint> {
        self.0.keys()
    }

    pub fn entries(&self) -> impl Iterator<Item = (usize, &Breakpoint)> {
        self.0.iter().map(|(&line, point)| (line, point))
    }

    /// Preserve the set-style API. Inserting an existing line never clears its condition.
    pub fn insert(&mut self, line: usize) -> bool {
        if self.contains(&line) {
            return false;
        }
        self.set(line, Breakpoint::Line);
        true
    }

    pub fn set(&mut self, line: usize, point: Breakpoint) {
        Arc::make_mut(&mut self.0).insert(line, point);
    }

    pub fn remove(&mut self, line: &usize) -> bool {
        Arc::make_mut(&mut self.0).remove(line).is_some()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn truncate(&mut self, line_count: usize) {
        if self.0.range(line_count..).next().is_some() {
            let _ = Arc::make_mut(&mut self.0).split_off(&line_count);
        }
    }
}

#[cfg(test)]
mod tests;

impl<'a> IntoIterator for &'a Breakpoints {
    type Item = &'a usize;
    type IntoIter = std::collections::btree_map::Keys<'a, usize, Breakpoint>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[derive(Debug, Clone)]
pub(crate) enum RowChange {
    Shift { at: usize, count: usize, insert: bool, hidden: Vec<(usize, Breakpoint)> },
    Rotate { first: usize, last: usize, up: bool },
}

impl RowChange {
    pub(super) fn delete(first: usize, last: usize) -> Self {
        Self::Shift { at: first, count: last - first + 1, insert: false, hidden: Vec::new() }
    }

    pub(super) fn edit(edit: &PendingSyntaxEdit) -> Option<Self> {
        let old = edit.old_end_pos.line;
        let new = edit.new_end_pos.line;
        if old == new {
            return None;
        }
        // A line split at column zero moves the old contents to the right.
        // A split in the middle retains the marker on the leading fragment.
        let at = old.min(new) + usize::from(edit.start_pos.character != 0);
        Some(Self::Shift { at, count: old.abs_diff(new), insert: old < new, hidden: Vec::new() })
    }

    pub(crate) fn apply(&mut self, markers: &mut Breakpoints, reverse: bool) {
        match self {
            Self::Shift { at, count, insert, hidden } => {
                let (at, count) = (*at, *count);
                if markers.0.range(at..).next().is_none() && hidden.is_empty() {
                    return;
                }
                let rows = Arc::make_mut(&mut markers.0);
                let tail = rows.split_off(&at);
                if *insert != reverse {
                    rows.extend(tail.into_iter().map(|(line, point)| (line + count, point)));
                    rows.extend(std::mem::take(hidden));
                } else {
                    for (line, point) in tail {
                        if line < at + count {
                            hidden.push((line, point));
                        } else {
                            rows.insert(line - count, point);
                        }
                    }
                }
            }
            Self::Rotate { first, last, up } => {
                let (first, last) = (*first, *last);
                if markers.0.range(first..=last).next().is_none() {
                    return;
                }
                let rows = Arc::make_mut(&mut markers.0);
                let mut block = rows.split_off(&first);
                rows.append(&mut block.split_off(&(last + 1)));
                for (line, point) in block {
                    let dest = match (*up != reverse, line) {
                        (true, n) if n == first => last,
                        (true, n) => n - 1,
                        (false, n) if n == last => first,
                        (false, n) => n + 1,
                    };
                    rows.insert(dest, point);
                }
            }
        }
    }
}
