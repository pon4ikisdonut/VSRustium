//! Source markers follow document lines. A text transaction records only its
//! structural edits and any markers that lost their line, not entire snapshots.
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Breakpoint {
    Line,
    Condition(String),
    HitCount(NonZeroU32),
    Log(String),
    /// Restored expressions stay inert until explicitly reviewed. Keep that
    /// state on the marker itself so line moves and undo cannot enable it.
    PendingCondition(String),
    PendingLog(String),
}

impl Breakpoint {
    pub fn needs_review(&self) -> bool {
        matches!(self, Self::PendingCondition(_) | Self::PendingLog(_))
    }

    pub(crate) fn require_review(&mut self) {
        match self {
            Self::Condition(text) => *self = Self::PendingCondition(std::mem::take(text)),
            Self::Log(text) => *self = Self::PendingLog(std::mem::take(text)),
            _ => {}
        }
    }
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

    /// A previously accepted expression must not follow a change of context.
    pub fn require_review(&mut self) {
        for point in Arc::make_mut(&mut self.0).values_mut() {
            point.require_review();
        }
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
    Reorder { first: usize, sources: Arc<[usize]> },
    Recovery { points: Breakpoints, links: Arc<[(usize, usize)]> },
}

// Each output row stores its original offset in this block. Only construct
// the inverse when projecting live markers forward through the permutation.
fn permutation(sources: &[usize], reverse: bool) -> Cow<'_, [usize]> {
    if reverse {
        return Cow::Borrowed(sources);
    }
    let mut targets = vec![0; sources.len()];
    for (to, &from) in sources.iter().enumerate() {
        targets[from] = to;
    }
    Cow::Owned(targets)
}

fn rotate(line: usize, first: usize, last: usize, up: bool) -> usize {
    match (up, line) {
        (true, n) if n == first => last,
        (true, n) => n - 1,
        (false, n) if n == last => first,
        (false, n) => n + 1,
    }
}

fn destinations(
    links: &[(usize, usize)],
    reverse: bool,
) -> impl Iterator<Item = (usize, usize)> + '_ {
    links.iter().map(move |&(draft, saved)| if reverse { (draft, saved) } else { (saved, draft) })
}

impl RowChange {
    pub(super) fn delete(first: usize, last: usize) -> Self {
        Self::Shift { at: first, count: last - first + 1, insert: false, hidden: Vec::new() }
    }

    // Use real Ropey row counts, not Tree-sitter's LF-only points. Editing
    // between CR and LF can split or join a line outside the replaced text.
    pub(super) fn edit(
        start: usize,
        end: usize,
        at_start: bool,
        before: usize,
        after: usize,
    ) -> Self {
        // A line split at column zero moves the old contents to the right.
        // A split in the middle retains the marker on the leading fragment.
        let at =
            end.saturating_sub(before.saturating_sub(after)).max(start) + usize::from(!at_start);
        Self::Shift {
            at,
            count: before.abs_diff(after),
            insert: before < after,
            hidden: Vec::new(),
        }
    }

    /// Follow only existing markers back to their original rows. Do not
    /// infer links for newly inserted text or rows hidden by a deletion.
    pub(crate) fn project(&self, rows: &mut Vec<(usize, usize)>, reverse: bool) {
        match self {
            Self::Shift { at, count, insert, .. } => rows.retain_mut(|(_, line)| {
                if *line >= *at {
                    if *insert != reverse {
                        *line += *count;
                    } else if *line >= *at + *count {
                        *line -= *count;
                    } else {
                        return false;
                    }
                }
                true
            }),
            Self::Rotate { first, last, up } => {
                for (_, line) in rows {
                    if (*first..=*last).contains(line) {
                        *line = rotate(*line, *first, *last, *up != reverse);
                    }
                }
            }
            Self::Reorder { first, sources } => {
                let targets = permutation(sources, reverse);
                for (_, line) in rows {
                    if (*first..*first + targets.len()).contains(line) {
                        *line = *first + targets[*line - *first];
                    }
                }
            }
            Self::Recovery { links, .. } => {
                let map: BTreeMap<_, _> = destinations(links, reverse).collect();
                rows.retain_mut(|(_, line)| {
                    let Some(dest) = map.get(line) else { return false };
                    *line = *dest;
                    true
                });
            }
        }
    }

    pub(crate) fn apply(&mut self, markers: &mut Breakpoints, reverse: bool) {
        match self {
            Self::Recovery { points, links } => {
                // Carry explicit removals and edits across a recovered draft's
                // undo boundary, even when several markers have identical text.
                for (from, to) in destinations(links, reverse) {
                    if let Some(point) = markers.get(from) {
                        points.set(to, point.clone());
                    } else {
                        points.remove(&to);
                    }
                }
                std::mem::swap(markers, points);
            }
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
                    let dest = rotate(line, first, last, *up != reverse);
                    rows.insert(dest, point);
                }
            }
            Self::Reorder { first, sources } => {
                let first = *first;
                let end = first + sources.len();
                if markers.0.range(first..end).next().is_none() {
                    return;
                }
                let targets = permutation(sources, reverse);
                let rows = Arc::make_mut(&mut markers.0);
                let mut block = rows.split_off(&first);
                rows.append(&mut block.split_off(&end));
                for (line, point) in block {
                    rows.insert(first + targets[line - first], point);
                }
            }
        }
    }
}
