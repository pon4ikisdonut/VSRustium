//! Deterministic overlap resolver for nested Tree-sitter highlight captures.
//!
//! Converts arbitrarily nested/overlapping raw captures into sorted, disjoint,
//! UTF-8 char-boundary-aligned [`HighlightSpan`]s.

use crate::token::{ceil_char_boundary, floor_char_boundary, HighlightKind, HighlightSpan};

/// A raw candidate capture before overlap resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawCapture {
    pub byte_start: usize,
    pub byte_end: usize,
    pub kind: HighlightKind,
    /// Order index from query cursor so later rules break ties deterministically.
    pub order: usize,
}

/// Resolves overlapping `captures` within `[range_start, range_end)` into sorted,
/// non-overlapping [`HighlightSpan`]s aligned strictly to UTF-8 char boundaries.
pub fn resolve_captures(
    text: &str,
    range_start: usize,
    range_end: usize,
    captures: &[RawCapture],
) -> Vec<HighlightSpan> {
    let r_start = floor_char_boundary(text, range_start);
    let r_end = ceil_char_boundary(text, range_end).max(r_start);
    if r_start == r_end || captures.is_empty() {
        return Vec::new();
    }

    // Collect sanitized captures clipped to [r_start, r_end).
    let mut clipped: Vec<RawCapture> = Vec::with_capacity(captures.len());
    let mut boundaries: Vec<usize> = Vec::with_capacity(captures.len() * 2 + 2);
    boundaries.push(r_start);
    boundaries.push(r_end);

    for cap in captures {
        if cap.kind == HighlightKind::Plain {
            continue;
        }
        let s = floor_char_boundary(text, cap.byte_start).max(r_start);
        let e = ceil_char_boundary(text, cap.byte_end).min(r_end);
        if s < e {
            clipped.push(RawCapture {
                byte_start: s,
                byte_end: e,
                kind: cap.kind,
                order: cap.order,
            });
            boundaries.push(s);
            boundaries.push(e);
        }
    }

    if clipped.is_empty() {
        return Vec::new();
    }

    boundaries.sort_unstable();
    boundaries.dedup();

    // Sweep-line over atomic boundary intervals using an active set.
    clipped.sort_by_key(|c| (c.byte_start, std::cmp::Reverse(c.byte_end - c.byte_start), c.order));

    let mut active: Vec<RawCapture> = Vec::new();
    let mut next_idx = 0usize;
    let mut result: Vec<HighlightSpan> = Vec::new();

    for pair in boundaries.windows(2) {
        let seg_start = pair[0];
        let seg_end = pair[1];
        if seg_start >= seg_end {
            continue;
        }

        while next_idx < clipped.len() && clipped[next_idx].byte_start <= seg_start {
            active.push(clipped[next_idx]);
            next_idx += 1;
        }
        active.retain(|c| c.byte_end > seg_start);

        if let Some(winner) = pick_winner(&active) {
            if let Some(last) = result.last_mut() {
                if last.kind == winner.kind && last.byte_end == seg_start {
                    last.byte_end = seg_end;
                    continue;
                }
            }
            result.push(HighlightSpan::new(seg_start, seg_end, winner.kind));
        }
    }

    result
}

fn pick_winner(active: &[RawCapture]) -> Option<RawCapture> {
    let mut best: Option<RawCapture> = None;
    for &cand in active {
        best = match best {
            None => Some(cand),
            Some(curr) => {
                if is_better(cand, curr) {
                    Some(cand)
                } else {
                    Some(curr)
                }
            }
        };
    }
    best
}

fn is_better(cand: RawCapture, curr: RawCapture) -> bool {
    let same_span = cand.byte_start == curr.byte_start && cand.byte_end == curr.byte_end;
    if same_span {
        // Never overwrite an explicit comment capture with a non-comment on the same span.
        if curr.kind == HighlightKind::Comment && cand.kind != HighlightKind::Comment {
            return false;
        }
        if cand.kind == HighlightKind::Comment && curr.kind != HighlightKind::Comment {
            return true;
        }
        // Standard Tree-sitter highlight semantics: when two patterns capture the
        // exact same node (e.g. YAML/JSON key captured first as @string then as
        // @property), the later more-specific pattern wins.
        return cand.order > curr.order;
    }

    // For nested/partially overlapping spans, compare explicit semantic precedence.
    let cand_prec = cand.kind.precedence();
    let curr_prec = curr.kind.precedence();
    if cand_prec != curr_prec {
        return cand_prec > curr_prec;
    }
    // On equal precedence, prefer the narrower (innermost) span.
    let cand_len = cand.byte_end - cand.byte_start;
    let curr_len = curr.byte_end - curr.byte_start;
    if cand_len != curr_len {
        return cand_len < curr_len;
    }
    // Final deterministic tie-breaker: later capture order wins.
    cand.order > curr.order
}
