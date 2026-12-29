//! Line alignment for the merge editor and the saved-file comparison.
use std::{collections::HashMap, ops::Range};

/// Emit ordered pairs of ranges, including matching runs. Return true
/// when the middle exceeds the caller's table budget and is grouped.
pub(crate) fn align<'a>(
    mut a: Range<usize>,
    mut b: Range<usize>,
    line_a: impl Fn(usize) -> &'a str,
    line_b: impl Fn(usize) -> &'a str,
    max_cells: usize,
    mut push: impl FnMut(Range<usize>, Range<usize>, bool),
) -> bool {
    let mut approximate = false;
    let (left, right) = (a.clone(), b.clone());
    while !a.is_empty() && !b.is_empty() && line_a(a.start) == line_b(b.start) {
        a.start += 1;
        b.start += 1;
    }
    push(left.start..a.start, right.start..b.start, false);
    while !a.is_empty() && !b.is_empty() && line_a(a.end - 1) == line_b(b.end - 1) {
        a.end -= 1;
        b.end -= 1;
    }
    let suffix = (a.end..left.end, b.end..right.end);
    if !a.is_empty() && !b.is_empty() {
        let cols = b.len() + 1;
        if (a.len() + 1).saturating_mul(cols) <= max_cells {
            // Intern once so a very long source line is never compared in
            // every cell of the longest-common-subsequence table.
            let mut ids = HashMap::new();
            let mut tokens = |lines: Range<usize>, line: &dyn Fn(usize) -> &'a str| {
                lines
                    .map(|n| {
                        let id = ids.len();
                        *ids.entry(line(n)).or_insert(id)
                    })
                    .collect::<Vec<_>>()
            };
            let x = tokens(a.clone(), &line_a);
            let y = tokens(b.clone(), &line_b);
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
                    push(a.start..start_a + i, b.start..start_b + j, true);
                    let first = i;
                    while i < x.len() && j < y.len() && x[i] == y[j] {
                        i += 1;
                        j += 1;
                    }
                    a.start = start_a + i;
                    b.start = start_b + j;
                    push(a.start - (i - first)..a.start, b.start - (i - first)..b.start, false);
                } else if lengths[p + cols] >= lengths[p + 1] {
                    i += 1;
                } else {
                    j += 1;
                }
            }
        } else {
            // Keep a compact linear fallback even for million-line deletions.
            approximate = true;
        }
    }
    push(a, b, true);
    push(suffix.0, suffix.1, false);
    approximate
}
