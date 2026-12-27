//! Code folding range detection using brace matching, indentation, and region markers.

use serde::{Deserialize, Serialize};
use vsr_core::LanguageId;

use crate::buffer::TextBuffer;

/// Classification of a foldable region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FoldKind {
    /// Block delimited by braces/brackets.
    Block,
    /// Indentation-scoped block (Python, YAML, etc.).
    Indent,
    /// Explicit `#region` / `#endregion` marker.
    Region,
    /// Multi-line comment block.
    Comment,
}

/// A foldable line range where `start_line` remains visible and lines
/// `(start_line + 1)..=end_line` can be collapsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoldRange {
    /// Header line that stays visible when folded (0-based).
    pub start_line: usize,
    /// Last line hidden when folded (0-based, strictly greater than `start_line`).
    pub end_line: usize,
    /// Folding heuristic that produced this range.
    pub kind: FoldKind,
}

/// Computes foldable regions for `buffer` using rules appropriate for `language`.
pub fn compute_folding_ranges(buffer: &TextBuffer, language: LanguageId) -> Vec<FoldRange> {
    let mut ranges = Vec::new();
    let total_lines = buffer.len_lines();
    if total_lines < 2 {
        return ranges;
    }

    let use_indent =
        matches!(language, LanguageId::Python | LanguageId::Yaml | LanguageId::Markdown);

    if use_indent {
        compute_indent_folds(buffer, &mut ranges);
    } else {
        compute_brace_folds(buffer, &mut ranges);
    }
    compute_region_folds(buffer, &mut ranges);

    ranges.sort_by_key(|r| (r.start_line, std::cmp::Reverse(r.end_line)));
    ranges.dedup_by_key(|r| r.start_line);
    ranges
}

fn compute_brace_folds(buffer: &TextBuffer, out: &mut Vec<FoldRange>) {
    let total_lines = buffer.len_lines();
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut in_block_comment_start: Option<usize> = None;

    for line_idx in 0..total_lines {
        let line = buffer.line_content(line_idx);
        let mut chars = line.chars().peekable();
        let mut in_string: Option<char> = None;
        let mut escaped = false;

        while let Some(ch) = chars.next() {
            if let Some(start) = in_block_comment_start {
                if ch == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    in_block_comment_start = None;
                    if line_idx > start {
                        out.push(FoldRange {
                            start_line: start,
                            end_line: line_idx,
                            kind: FoldKind::Comment,
                        });
                    }
                }
                continue;
            }
            if let Some(quote) = in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == quote {
                    in_string = None;
                }
                continue;
            }
            if ch == '/' && chars.peek() == Some(&'/') {
                break;
            }
            if ch == '/' && chars.peek() == Some(&'*') {
                chars.next();
                in_block_comment_start = Some(line_idx);
                continue;
            }
            if ch == '"' || ch == '\'' || ch == '`' {
                in_string = Some(ch);
                continue;
            }

            match ch {
                '{' | '[' => stack.push((ch, line_idx)),
                '}' | ']' => {
                    let want = if ch == '}' { '{' } else { '[' };
                    if let Some(pos) = stack.iter().rposition(|&(c, _)| c == want) {
                        let (_, start_line) = stack.remove(pos);
                        stack.truncate(pos);
                        if line_idx > start_line {
                            out.push(FoldRange {
                                start_line,
                                end_line: line_idx,
                                kind: FoldKind::Block,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn compute_indent_folds(buffer: &TextBuffer, out: &mut Vec<FoldRange>) {
    let total_lines = buffer.len_lines();
    let mut stack: Vec<(usize, usize)> = Vec::new(); // (indent, line_idx)
    let mut last_non_empty = 0usize;

    for line_idx in 0..total_lines {
        let line = buffer.line_content(line_idx);
        if line.trim().is_empty() {
            continue;
        }
        let indent = leading_visual_indent(&line);
        while let Some(&(top_indent, start_line)) = stack.last() {
            if indent <= top_indent {
                stack.pop();
                if last_non_empty > start_line {
                    out.push(FoldRange {
                        start_line,
                        end_line: last_non_empty,
                        kind: FoldKind::Indent,
                    });
                }
            } else {
                break;
            }
        }
        stack.push((indent, line_idx));
        last_non_empty = line_idx;
    }

    while let Some((_, start_line)) = stack.pop() {
        if last_non_empty > start_line {
            out.push(FoldRange { start_line, end_line: last_non_empty, kind: FoldKind::Indent });
        }
    }
}

fn compute_region_folds(buffer: &TextBuffer, out: &mut Vec<FoldRange>) {
    let total_lines = buffer.len_lines();
    let mut stack: Vec<usize> = Vec::new();

    for line_idx in 0..total_lines {
        let line = buffer.line_content(line_idx);
        let lower = line.to_ascii_lowercase();
        if lower.contains("#endregion") {
            if let Some(start_line) = stack.pop() {
                if line_idx > start_line {
                    out.push(FoldRange { start_line, end_line: line_idx, kind: FoldKind::Region });
                }
            }
        } else if lower.contains("#region") {
            stack.push(line_idx);
        }
    }
}

fn leading_visual_indent(line: &str) -> usize {
    let mut count = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => count += 1,
            '\t' => count += 4,
            _ => break,
        }
    }
    count
}
