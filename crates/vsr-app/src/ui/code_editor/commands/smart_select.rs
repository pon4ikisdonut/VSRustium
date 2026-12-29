//! A single reversible chain for the active editor. Never put selection
//! changes on the text undo stack or require a parser to be running.

use super::{
    version, Context, DocumentId, EditorDocument, Id, LanguageId, NotificationLevel, VsrAppState,
};
use crate::ui::code_editor::FULL_SYNTAX_LIMIT;
use std::ops::Range;
use vsr_editor::{
    brackets::enclosing_brackets, is_word_char, normalize_cursors, Cursor, TextBuffer,
};
use vsr_syntax::SyntaxHighlighter;

const MAX_CURSORS: usize = 512;
const MAX_STEPS: usize = 128;
const EDGE_LIMIT: usize = 2048;

#[derive(Clone)]
struct History {
    tab: u64,
    document: (DocumentId, u64, LanguageId),
    current: Vec<Cursor>,
    previous: Vec<Vec<Cursor>>,
}

fn slot() -> Id {
    Id::new("editor-smart-selection")
}

// Check after input too: leaving a selection and manually returning to its
// coordinates must not resurrect a previous expansion chain.
pub(crate) fn discard_stale_selection(state: &VsrAppState, ctx: &Context) {
    ctx.data_mut(|d| {
        let history = d.get_temp_mut_or_default::<Option<History>>(slot());
        if let Some(h) = history {
            if state.active_tab != Some(h.tab)
                || state
                    .active_doc()
                    .is_none_or(|doc| h.document != version(doc) || h.current != doc.cursors)
            {
                *history = None;
            }
        }
    });
}

pub(super) fn change(state: &mut VsrAppState, ctx: &Context, expand: bool) {
    discard_stale_selection(state, ctx);
    let (Some(tab), Some(doc)) = (state.active_tab, state.active_doc()) else { return };
    if doc.cursors.len() > MAX_CURSORS {
        state.toast(NotificationLevel::Info, "Smart selection supports up to 512 cursors.");
        return;
    }
    if doc.cursors.is_empty() || doc.cursors.iter().any(|c| c.end() > doc.buffer.len_chars()) {
        return;
    }
    let mut history =
        ctx.data_mut(|d| d.remove_temp::<Option<History>>(slot())).flatten().unwrap_or_else(|| {
            History { tab, document: version(doc), current: doc.cursors.clone(), previous: vec![] }
        });
    if expand {
        if history.previous.len() == MAX_STEPS {
            ctx.data_mut(|d| d.insert_temp(slot(), Some(history)));
            state.toast(NotificationLevel::Info, "Smart selection reached its 128-step limit.");
            return;
        }
        let next = expanded(doc, &state.highlighter);
        if next == history.current {
            ctx.data_mut(|d| d.insert_temp(slot(), Some(history)));
            return;
        }
        history.previous.push(std::mem::replace(&mut history.current, next));
    } else {
        let Some(previous) = history.previous.pop() else { return };
        history.current = previous;
    }
    let Some(doc) = state.active_doc_mut() else { return };
    doc.cursors.clone_from(&history.current);
    doc.history.break_coalesce();
    state.reveal_target = Some((doc.id, doc.version, doc.cursor_position()));
    state.cursor_blink_epoch = std::time::Instant::now();
    state.completion_popup.open = false;
    state.invalidate_snippet_session();
    if !history.previous.is_empty() {
        ctx.data_mut(|d| d.insert_temp(slot(), Some(history)));
    }
    ctx.request_repaint();
}

fn expanded(doc: &EditorDocument, syntax: &SyntaxHighlighter) -> Vec<Cursor> {
    let b = &doc.buffer;
    let mut pairs = None;
    let mut next = Vec::with_capacity(doc.cursors.len());
    for (i, &cursor) in doc.cursors.iter().enumerate() {
        if cursor.start() == 0 && cursor.end() == b.len_chars() {
            next.push(cursor);
            continue;
        }
        let current = cursor.start()..cursor.end();
        let range = word(b, &current).unwrap_or_else(|| {
            let pair = if b.len_bytes() <= FULL_SYNTAX_LIMIT {
                pairs.get_or_insert_with(|| enclosing_brackets(b, &doc.cursors))[i].clone()
            } else {
                None
            };
            enclosing(doc, syntax, current, pair)
        });
        next.push(if cursor.is_reversed() {
            Cursor::selection(range.end, range.start)
        } else {
            Cursor::selection(range.start, range.end)
        });
    }
    // When two carets grow into the same node, type over it only once.
    // Shrink restores the exact set from before normalization.
    normalize_cursors(&mut next, b);
    next
}

fn word(b: &TextBuffer, current: &Range<usize>) -> Option<Range<usize>> {
    let mut before = b.rope().chars_at(current.start);
    let left = std::iter::from_fn(|| before.prev())
        .take(EDGE_LIMIT + 1)
        .take_while(|&ch| is_word_char(ch))
        .count();
    let right = b
        .rope()
        .chars_at(current.start)
        .take(EDGE_LIMIT + 1)
        .take_while(|&ch| is_word_char(ch))
        .count();
    let word = current.start - left..current.start + right;
    (word.end >= current.end && word.len() > current.len() && word.len() <= EDGE_LIMIT)
        .then_some(word)
}

fn trimmed(b: &TextBuffer, range: Range<usize>) -> Option<Range<usize>> {
    let mut before = b.rope().chars_at(range.end);
    let right = std::iter::from_fn(|| before.prev())
        .take(range.len().min(EDGE_LIMIT + 1))
        .take_while(|ch| ch.is_whitespace())
        .count();
    let left = b
        .rope()
        .chars_at(range.start)
        .take(range.len().min(EDGE_LIMIT + 1))
        .take_while(|ch| ch.is_whitespace())
        .count();
    (left.max(right) <= EDGE_LIMIT && left + right < range.len())
        .then_some(range.start + left..range.end - right)
}

fn enclosing(
    doc: &EditorDocument,
    syntax: &SyntaxHighlighter,
    current: Range<usize>,
    pair: Option<Range<usize>>,
) -> Range<usize> {
    let b = &doc.buffer;
    let mut best = 0..b.len_chars();
    let mut consider = |range: Range<usize>| {
        if range.start <= current.start
            && current.end <= range.end
            && range.len() > current.len()
            && range.len() < best.len()
        {
            best = range;
        }
    };
    if let Some(outer) = pair {
        let inner = outer.start + 1..outer.end - 1;
        if let Some(content) = trimmed(b, inner.clone()) {
            consider(content);
        }
        consider(inner);
        consider(outer);
    }
    let start = b.char_to_byte(current.start);
    if let Some(nodes) = syntax.selection_ranges(doc.id, doc.version, doc.language, start) {
        let end = b.char_to_byte(current.end);
        for node in nodes.into_iter().rev() {
            if node.end < end || node == (start..end) || node.end > b.len_bytes() {
                continue;
            }
            let range = b.byte_to_char(node.start)..b.byte_to_char(node.end);
            let splits_crlf =
                |at| at > 0 && b.char_at(at) == Some('\n') && b.char_at(at - 1) == Some('\r');
            if !splits_crlf(range.start) && !splits_crlf(range.end) {
                consider(range);
                break;
            }
        }
    }
    let first = b.char_to_line(current.start);
    let last = b.char_to_line(current.end.saturating_sub(1).max(current.start));
    let lines = b.line_to_char(first)..b.line_to_char(last) + b.line_len_chars(last);
    if let Some(content) = trimmed(b, lines.clone()) {
        consider(content);
    }
    if lines.is_empty() {
        consider(lines.start..lines.start + b.line_len_chars_with_ending(first));
    } else {
        consider(lines.clone());
    }
    if let Some(block) = (lines.end <= current.end).then(|| paragraph(b, first, last)).flatten() {
        consider(block);
    }
    best
}

// In plain text, grow to adjacent nonblank lines. Give up on a side if
// finding its actual boundary would require scanning an unbounded paragraph.
fn paragraph(b: &TextBuffer, first: usize, last: usize) -> Option<Range<usize>> {
    let edge = |from: usize, step: isize| {
        let mut line = from;
        let mut budget = EDGE_LIMIT;
        for _ in 0..64 {
            let slice = b.line_slice(line)?;
            budget = budget.checked_sub(slice.len_chars())?;
            if slice.chars().all(char::is_whitespace) {
                return if line == from { None } else { line.checked_add_signed(-step) };
            }
            let Some(next) = line.checked_add_signed(step).filter(|&i| i < b.len_lines()) else {
                return Some(line);
            };
            line = next;
        }
        None
    };
    let top = edge(first, -1)?;
    let bottom = edge(last, 1)?;
    Some(b.line_to_char(top)..b.line_to_char(bottom) + b.line_len_chars(bottom))
}

#[test]
fn large_documents_use_local_words_and_whole_lines_without_partial_pairs() {
    let text = format!("f(α, β)\r\n{}", "x".repeat(FULL_SYNTAX_LIMIT));
    let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, &text);
    doc.cursors[0] = Cursor::collapsed(2);
    let syntax = SyntaxHighlighter::new();
    doc.cursors = expanded(&doc, &syntax);
    assert_eq!(doc.cursors, [Cursor::selection(2, 3)]);
    doc.cursors = expanded(&doc, &syntax);
    assert_eq!(doc.cursors, [Cursor::selection(0, 7)]);
    doc.cursors[0] = Cursor::collapsed(10);
    assert_eq!(expanded(&doc, &syntax), [Cursor::selection(9, doc.buffer.len_chars())]);
}
