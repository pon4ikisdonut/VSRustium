//! VS Code-style snippet matching, expansion, and tabstop session helpers.
//!
//! The configuration crate owns snippet parsing and placeholder expansion. This
//! module adapts those results to the app's character-indexed editor documents
//! and keeps the small amount of state needed while navigating tabstops.

use std::collections::BTreeMap;

use vsr_config::{
    snippets::{try_expand_snippet, MAX_OUTPUT_BYTES},
    Snippet, SnippetContext,
};
use vsr_core::{DocumentId, LanguageId, LineEnding};
use vsr_editor::{normalize_line_endings, Cursor, EditGroup, EditOp, EditorDocument};

/// A tabstop range in absolute Unicode-scalar (character) document offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetTabstop {
    pub index: usize,
    pub source_order: usize,
    pub source_order_end: usize,
    pub start_char: usize,
    pub end_char: usize,
}

/// State for the snippet currently being navigated in one editor tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetSession {
    pub tab_id: u64,
    pub doc_id: DocumentId,
    /// Document version immediately after expansion or the last tabstop move.
    pub version: u64,
    revision: u64,
    /// Navigation-ordered tabstops, including the final `$0` when navigable.
    pub tabstops: Vec<SnippetTabstop>,
    pub current: usize,
    /// Cursors expected while this session is active. Any other cursor state
    /// means the user moved the cursor and the session should be discarded.
    pub expected_cursors: Vec<Cursor>,
}

/// A snippet trigger matched immediately before the cursor on one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetMatch {
    pub name: String,
    pub prefix: String,
    /// Start and end character offsets relative to the start of the line.
    pub start_char: usize,
    pub end_char: usize,
    pub snippet: Snippet,
}

/// Expanded text and tabstop ranges relative to the start of the inserted text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetExpansion {
    pub text: String,
    pub tabstops: Vec<SnippetTabstop>,
}

/// Result of attempting to move to another snippet tabstop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnippetCycleResult {
    /// A non-final tabstop is selected and the session remains active.
    Moved,
    /// The final `$0` tabstop is selected; the caller should end the session.
    Finished,
    /// The session is stale or cannot move in the requested direction.
    Fallback,
}

/// Returns whether a VS Code snippet `scope` includes `language`.
///
/// Scopes are comma-separated language identifiers. `*` is accepted as a
/// convenient global scope; an absent scope applies to every language.
#[must_use]
pub fn scope_matches(scope: Option<&str>, language: LanguageId) -> bool {
    let Some(scope) = scope else {
        return true;
    };
    let language = language.as_str();
    scope.split(',').map(str::trim).any(|candidate| candidate == "*" || candidate == language)
}

/// Finds the longest snippet prefix ending at `cursor_char` on `line`.
///
/// Word-like triggers require word boundaries on both sides, preventing a
/// trigger such as `fn` from expanding inside `myfn` or `fnx`. The returned
/// offsets are character offsets relative to `line`, not byte offsets.
#[must_use]
pub fn find_snippet_match(
    registry: &BTreeMap<String, Snippet>,
    line: &str,
    cursor_char: usize,
    language: LanguageId,
) -> Option<SnippetMatch> {
    let chars: Vec<char> = line.chars().collect();
    let cursor = cursor_char.min(chars.len());
    let mut best: Option<(usize, SnippetMatch)> = None;

    for (name, snippet) in registry {
        if !scope_matches(snippet.scope.as_deref(), language) {
            continue;
        }
        for prefix in snippet.prefix.prefixes() {
            let prefix_chars: Vec<char> = prefix.chars().collect();
            if prefix_chars.is_empty() || cursor < prefix_chars.len() {
                continue;
            }
            let start = cursor - prefix_chars.len();
            if chars.get(start..cursor) != Some(prefix_chars.as_slice())
                || !prefix_has_boundaries(&chars, start, cursor, &prefix_chars)
            {
                continue;
            }

            let prefix_len = prefix_chars.len();
            let replace_best = match &best {
                None => true,
                Some((best_len, _)) => prefix_len > *best_len,
            };
            if replace_best {
                best = Some((
                    prefix_len,
                    SnippetMatch {
                        name: name.clone(),
                        prefix: prefix.to_owned(),
                        start_char: start,
                        end_char: cursor,
                        snippet: snippet.clone(),
                    },
                ));
            }
        }
    }

    best.map(|(_, matched)| matched)
}

fn prefix_has_boundaries(chars: &[char], start: usize, end: usize, prefix: &[char]) -> bool {
    if let Some(first) = prefix.first() {
        if is_word_char(*first) && start > 0 && is_word_char(chars[start - 1]) {
            return false;
        }
    }
    if let Some(last) = prefix.last() {
        if is_word_char(*last) && end < chars.len() && is_word_char(chars[end]) {
            return false;
        }
    }
    true
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Expands a snippet using the document's line-ending convention.
///
/// Both the body and context strings are normalized before placeholder
/// expansion so the returned character offsets describe the exact text that
/// will be inserted, including for CRLF documents and multiline clipboards.
#[must_use]
pub fn expand_snippet_for_document(
    snippet: &Snippet,
    ctx: &SnippetContext,
    ending: LineEnding,
) -> SnippetExpansion {
    try_expand_for_document(snippet, ctx, ending)
        .unwrap_or_else(|| SnippetExpansion { text: String::new(), tabstops: Vec::new() })
}

fn try_expand_for_document(
    snippet: &Snippet,
    ctx: &SnippetContext,
    ending: LineEnding,
) -> Option<SnippetExpansion> {
    expand_body(&snippet.body.as_text(), ctx, ending)
}

pub(crate) fn expand_body(
    body: &str,
    ctx: &SnippetContext,
    ending: LineEnding,
) -> Option<SnippetExpansion> {
    let body = normalize_line_endings(body, ending);
    let ctx = normalize_context(ctx, ending);
    let expanded = try_expand_snippet(&body, &ctx)?;
    let tabstops = expanded
        .tabstops
        .into_iter()
        .map(|stop| SnippetTabstop {
            index: stop.index,
            source_order: stop.source_order,
            source_order_end: stop.source_order_end,
            start_char: stop.start_char,
            end_char: stop.end_char,
        })
        .collect();
    Some(SnippetExpansion { text: expanded.text, tabstops })
}

fn normalize_context(ctx: &SnippetContext, ending: LineEnding) -> SnippetContext {
    let mut normalized = ctx.clone();
    normalized.tm_filename = normalize_line_endings(&ctx.tm_filename, ending);
    normalized.tm_filename_base = normalize_line_endings(&ctx.tm_filename_base, ending);
    normalized.tm_filepath = normalize_line_endings(&ctx.tm_filepath, ending);
    normalized.clipboard = normalize_line_endings(&ctx.clipboard, ending);
    normalized
}

/// Replaces a matched prefix with an expanded snippet as one undoable edit.
///
/// The returned session is empty when there are no navigable non-zero
/// tabstops. The caller can therefore use `None` from this function to mean
/// “invalid match” and `session.tabstops.is_empty()` to mean “expanded, but no
/// tabstop navigation is needed.”
pub fn apply_expansion(
    doc: &mut EditorDocument,
    tab_id: u64,
    matched: &SnippetMatch,
    line_start_char: usize,
    ctx: &SnippetContext,
) -> Option<SnippetSession> {
    let start = line_start_char.checked_add(matched.start_char)?;
    let end = line_start_char.checked_add(matched.end_char)?;
    if end < start || end > doc.buffer.len_chars() {
        return None;
    }
    let old_text = doc.buffer.slice_chars(start, end);
    if old_text.as_str() != matched.prefix.as_str() {
        return None;
    }

    let expansion = try_expand_for_document(&matched.snippet, ctx, doc.buffer.line_ending())?;
    apply_prepared(doc, tab_id, start, old_text, expansion)
}

/// Commit a checked replacement using the same final stop and linked-edit
/// session for a typed prefix and for an explicit editor command.
pub(crate) fn apply_prepared(
    doc: &mut EditorDocument,
    tab_id: u64,
    start: usize,
    old_text: String,
    expansion: SnippetExpansion,
) -> Option<SnippetSession> {
    let text_len = expansion.text.chars().count();
    let insertion_end = start.checked_add(text_len)?;
    let mut tabstops: Vec<SnippetTabstop> = expansion
        .tabstops
        .into_iter()
        .map(|stop| {
            let stop_start = start.saturating_add(stop.start_char).min(insertion_end);
            let stop_end = start.saturating_add(stop.end_char).min(insertion_end).max(stop_start);
            SnippetTabstop { start_char: stop_start, end_char: stop_end, ..stop }
        })
        .collect();

    let has_navigable_stop = tabstops.iter().any(|stop| stop.index != 0);
    // VS Code treats the end of a snippet as the implicit final tabstop when
    // the body does not contain an explicit `$0`.
    if has_navigable_stop && !tabstops.iter().any(|stop| stop.index == 0) {
        tabstops.push(SnippetTabstop {
            index: 0,
            source_order: tabstops.len(),
            source_order_end: tabstops.len() + 1,
            start_char: insertion_end,
            end_char: insertion_end,
        });
    }

    let initial_stop = if has_navigable_stop {
        tabstops.iter().position(|stop| stop.index != 0)
    } else {
        tabstops.iter().position(|stop| stop.index == 0)
    };
    let initial_cursor = initial_stop.map_or_else(
        || Cursor::collapsed(insertion_end),
        |index| cursor_for_tabstop(&tabstops[index]),
    );

    // apply_ops records the exact old/new text, queues PendingSyntaxEdit, and
    // increments the document version used by the existing LSP didChange path.
    doc.apply_ops(
        vec![EditOp::new(start, old_text, expansion.text)],
        vec![initial_cursor],
        EditGroup::Command,
    );

    Some(SnippetSession {
        tab_id,
        doc_id: doc.id,
        version: doc.version,
        revision: doc.history.current_revision(),
        tabstops: if has_navigable_stop { tabstops } else { Vec::new() },
        current: 0,
        expected_cursors: doc.cursors.clone(),
    })
}

fn cursor_for_tabstop(stop: &SnippetTabstop) -> Cursor {
    if stop.start_char == stop.end_char {
        Cursor::collapsed(stop.start_char)
    } else {
        Cursor::selection(stop.start_char, stop.end_char)
    }
}

impl SnippetSession {
    /// Reconciles an edit that happened within the active tabstop.
    ///
    /// Returns `true` if the session remains valid after the edit (with tabstop
    /// offsets shifted by the edit delta), or `false` if the session should be
    /// invalidated (e.g., the edit was outside the active tabstop, the cursor
    /// was moved away, or the document identity changed).
    ///
    /// `cursors_before` must be the cursor state immediately before the edit.
    pub fn on_edit(&mut self, doc: &mut EditorDocument, cursors_before: &[Cursor]) -> bool {
        if self.doc_id != doc.id || self.expected_cursors != cursors_before {
            return false;
        }
        if self.version == doc.version {
            return self.expected_cursors == doc.cursors;
        }
        if self.version.checked_add(1) != Some(doc.version) || doc.cursors.len() != 1 {
            return false;
        }
        let Some(active) = self.tabstops.get(self.current) else { return false };
        let Some(op) = doc.history.last_single_edit(self.revision) else { return false };
        let removed = op.old_text.chars().count();
        let delta = op.new_text.chars().count() as isize - removed as isize;
        if active.index == 0
            || op.start_char < active.start_char
            || op.start_char + removed > active.end_char
            || doc.primary_cursor().start() < active.start_char
            || doc.primary_cursor().end() > active.end_char.saturating_add_signed(delta)
        {
            return false;
        }

        // Equal indices are contiguous and stable in navigation order. The
        // primary (leftmost) occurrence already changed, so every mirror's
        // current position includes exactly one delta.
        let index = active.index;
        let group = &self.tabstops[self.current..];
        let group = &group[..group.partition_point(|stop| stop.index == index)];
        let relative = op.start_char - active.start_char;
        // A later paste can also fan out to all mirrors. Keep the primary edit
        // and end the session if copying it would exceed the expansion budget.
        let mirror_bytes =
            op.old_text.len().saturating_add(op.new_text.len()).saturating_mul(group.len() - 1);
        if mirror_bytes > MAX_OUTPUT_BYTES {
            return false;
        }
        let mirrors: Vec<_> = group[1..]
            .iter()
            .rev()
            .map(|stop| {
                EditOp::new(
                    stop.start_char.saturating_add_signed(delta) + relative,
                    op.old_text.clone(),
                    op.new_text.clone(),
                )
            })
            .collect();
        if !mirrors.is_empty() && !doc.apply_linked_edits(&mirrors) {
            return false;
        }

        let active_order = active.source_order;
        let affected = group.to_vec();
        self.tabstops.retain_mut(|stop| {
            let mut start_shift = 0;
            let mut end_shift = 0;
            for edited in &affected {
                if stop.source_order == edited.source_order
                    || (stop.source_order < edited.source_order
                        && edited.source_order < stop.source_order_end)
                {
                    // Replacing text inside this stop only changes its end.
                    end_shift += delta;
                } else if edited.source_order < stop.source_order
                    && stop.source_order < edited.source_order_end
                {
                    let edit_start = edited.start_char + relative;
                    let edit_end = edit_start + removed;
                    if edit_end <= stop.start_char {
                        start_shift += delta;
                        end_shift += delta;
                    } else if edit_start < stop.end_char {
                        // The parent edit replaced some or all of this child.
                        return false;
                    }
                } else if edited.source_order < stop.source_order {
                    // Source order disambiguates unrelated coincident empty stops.
                    start_shift += delta;
                    end_shift += delta;
                }
            }
            stop.start_char = stop.start_char.saturating_add_signed(start_shift);
            stop.end_char = stop.end_char.saturating_add_signed(end_shift);
            true
        });
        self.current = self
            .tabstops
            .iter()
            .position(|stop| stop.source_order == active_order)
            .expect("the active stop survives its own edit");
        self.revision = doc.history.current_revision();
        self.version = doc.version;
        self.expected_cursors = doc.cursors.clone();

        true
    }
}

/// Moves an active session to its next or previous tabstop.
///
/// The session must have been reconciled after any edits via
/// [`SnippetSession::on_edit`]. Stale sessions (wrong document, version or
/// cursor mismatch, empty tabstops) and reverse movement before the first
/// tabstop return [`SnippetCycleResult::Fallback`], allowing the editor to use
/// its normal indent/dedent behavior. Selecting `$0` returns `Finished` after
/// placing the cursor there.
pub fn cycle_snippet_tabstop(
    session: &mut SnippetSession,
    doc: &mut EditorDocument,
    reverse: bool,
) -> SnippetCycleResult {
    if session.doc_id != doc.id
        || session.version != doc.version
        || session.expected_cursors != doc.cursors
        || session.tabstops.is_empty()
        || session.current >= session.tabstops.len()
    {
        return SnippetCycleResult::Fallback;
    }

    let index = session.tabstops[session.current].index;
    let next = if reverse {
        session.current.checked_sub(1).map(|previous| {
            let previous_index = session.tabstops[previous].index;
            session.tabstops[..=previous].partition_point(|stop| stop.index != previous_index)
        })
    } else {
        let next = session.current
            + session.tabstops[session.current..].partition_point(|stop| stop.index == index);
        (next < session.tabstops.len()).then_some(next)
    };
    let Some(next) = next else {
        return SnippetCycleResult::Fallback;
    };
    let stop = session.tabstops[next].clone();
    if stop.end_char > doc.buffer.len_chars() {
        return SnippetCycleResult::Fallback;
    }

    session.current = next;
    doc.cursors = vec![cursor_for_tabstop(&stop)];
    doc.history.break_coalesce();
    session.expected_cursors = doc.cursors.clone();

    if stop.index == 0 {
        SnippetCycleResult::Finished
    } else {
        SnippetCycleResult::Moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_config::{SnippetBody, SnippetPrefix};

    fn snippet(name: &str, prefix: &str, body: &str, scope: Option<&str>) -> (String, Snippet) {
        (
            name.to_owned(),
            Snippet {
                prefix: SnippetPrefix::Single(prefix.to_owned()),
                body: SnippetBody::Line(body.to_owned()),
                description: None,
                scope: scope.map(str::to_owned),
            },
        )
    }

    #[test]
    fn oversized_snippet_leaves_the_trigger_and_history_unchanged() {
        let registry = BTreeMap::from([snippet("pair", "pair", "${1:$CLIPBOARD}$1", None)]);
        let matched =
            find_snippet_match(&registry, "pair", 4, LanguageId::PlainText).expect("valid snippet");
        let mut doc = EditorDocument::from_text(DocumentId(2), None, LanguageId::PlainText, "pair");
        let version = doc.version;
        let ctx = SnippetContext::from_file(None, 1, "x".repeat(MAX_OUTPUT_BYTES / 2 + 1));
        assert!(apply_expansion(&mut doc, 7, &matched, 0, &ctx).is_none());
        assert_eq!(doc.buffer.text(), "pair");
        assert_eq!(doc.version, version);
    }

    #[test]
    fn large_mirror_edit_keeps_only_the_primary_change() {
        let registry = BTreeMap::from([snippet("triple", "tri", "$1/$1/$1", None)]);
        let matched =
            find_snippet_match(&registry, "tri", 3, LanguageId::PlainText).expect("valid snippet");
        let mut doc = EditorDocument::from_text(DocumentId(2), None, LanguageId::PlainText, "tri");
        let mut session = apply_expansion(&mut doc, 7, &matched, 0, &SnippetContext::default())
            .expect("valid snippet");
        let before = doc.cursors.clone();
        let text = "x".repeat(MAX_OUTPUT_BYTES / 2 + 1);
        doc.insert_text(&text);
        assert!(!session.on_edit(&mut doc, &before));
        assert_eq!(doc.buffer.text(), format!("{text}//"));
    }

    #[test]
    fn editing_nested_stops_updates_mirrors_and_parent_ranges() {
        let registry = BTreeMap::from([snippet("pair", "pair", "${1:a${2:🦀}}/$1/$0", None)]);
        let matched = find_snippet_match(&registry, "pair", 4, LanguageId::PlainText)
            .expect("valid nested snippet fixture");
        let mut doc = EditorDocument::from_text(DocumentId(2), None, LanguageId::PlainText, "pair");
        let mut session = apply_expansion(&mut doc, 7, &matched, 0, &SnippetContext::default())
            .expect("valid nested snippet fixture");
        assert_eq!(cycle_snippet_tabstop(&mut session, &mut doc, false), SnippetCycleResult::Moved);
        let before = doc.cursors.clone();
        doc.insert_text("xy");
        assert!(session.on_edit(&mut doc, &before));
        assert_eq!(doc.buffer.text(), "axy/axy/");
        assert_eq!(cycle_snippet_tabstop(&mut session, &mut doc, true), SnippetCycleResult::Moved);
        assert_eq!(doc.primary_cursor().range(), (0, 3));
        let before = doc.cursors.clone();
        doc.insert_text("z");
        assert!(session.on_edit(&mut doc, &before));
        assert_eq!(doc.buffer.text(), "z/z/");
        assert!(session.tabstops.iter().all(|stop| stop.index != 2));
        assert_eq!(
            cycle_snippet_tabstop(&mut session, &mut doc, false),
            SnippetCycleResult::Finished
        );
        assert_eq!(doc.primary_cursor().head, 4);
    }

    #[test]
    fn prefix_matching_honors_scope_length_and_word_boundaries() {
        let registry = BTreeMap::from([
            snippet("rust-fn", "fn", "fn $1$0", Some("rust")),
            snippet("js-fn", "fn", "function $1$0", Some("javascript")),
            snippet("global-for", "for", "for ($1; $2; $0)", None),
            snippet("long-fn", "fn main", "fn main() $0", Some("rust")),
        ]);

        let matched = find_snippet_match(&registry, "    fn", 6, LanguageId::Rust)
            .expect("Rust fn snippet should match");
        assert_eq!(matched.name, "rust-fn");
        assert_eq!((matched.start_char, matched.end_char), (4, 6));
        assert_eq!(
            find_snippet_match(&registry, "fn", 2, LanguageId::JavaScript)
                .expect("JavaScript fn snippet should match")
                .name,
            "js-fn"
        );
        assert_eq!(
            find_snippet_match(&registry, "for", 3, LanguageId::Rust)
                .expect("global snippet should match")
                .name,
            "global-for"
        );
        assert_eq!(
            find_snippet_match(&registry, "fn main", 7, LanguageId::Rust)
                .expect("longest prefix should win")
                .name,
            "long-fn"
        );
        assert!(find_snippet_match(&registry, "myfn", 4, LanguageId::Rust).is_none());
        assert!(find_snippet_match(&registry, "fnx", 2, LanguageId::Rust).is_none());
    }

    #[test]
    fn expansion_uses_document_edits_and_selects_first_tabstop() {
        let registry =
            BTreeMap::from([snippet("rust-fn", "fn", "fn ${1:name}() {\n    $0\n}", Some("rust"))]);
        let matched =
            find_snippet_match(&registry, "fn", 2, LanguageId::Rust).expect("snippet should match");
        let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, "fn");
        doc.cursors = vec![Cursor::collapsed(2)];
        let ctx = SnippetContext::from_file(None, 1, "");

        let session = apply_expansion(&mut doc, 42, &matched, 0, &ctx)
            .expect("matched expansion should apply");
        assert_eq!(doc.buffer.text(), "fn name() {\n    \n}");
        assert_eq!(doc.version, 2);
        assert_eq!(doc.history.undo_len(), 1);
        assert!(doc.has_pending_syntax_edits());
        assert!(!session.tabstops.is_empty());
        let first = &session.tabstops[0];
        assert_eq!(first.index, 1);
        assert_eq!(doc.buffer.slice_chars(first.start_char, first.end_char), "name");
        assert_eq!(doc.primary_cursor().range(), (first.start_char, first.end_char));

        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), "fn");
    }

    #[test]
    fn tabstop_cycle_reaches_final_zero_and_rejects_stale_edits() {
        let registry = BTreeMap::from([snippet("pair", "pair", "${1:first}/${2:second}/$0", None)]);
        let matched = find_snippet_match(&registry, "pair", 4, LanguageId::PlainText)
            .expect("snippet should match");
        let mut doc = EditorDocument::from_text(DocumentId(2), None, LanguageId::PlainText, "pair");
        let ctx = SnippetContext::from_file(None, 1, "");
        let mut session = apply_expansion(&mut doc, 7, &matched, 0, &ctx)
            .expect("matched expansion should apply");

        assert_eq!(cycle_snippet_tabstop(&mut session, &mut doc, false), SnippetCycleResult::Moved);
        assert_eq!(session.current, 1);
        let second = session.tabstops[session.current].clone();
        assert_eq!(doc.buffer.slice_chars(second.start_char, second.end_char), "second");
        assert_eq!(
            cycle_snippet_tabstop(&mut session, &mut doc, false),
            SnippetCycleResult::Finished
        );
        assert_eq!(session.tabstops[session.current].index, 0);
        assert_eq!(doc.primary_cursor().head, doc.buffer.len_chars());

        doc.insert_text("changed");
        assert_eq!(
            cycle_snippet_tabstop(&mut session, &mut doc, false),
            SnippetCycleResult::Fallback
        );
    }

    #[test]
    fn expansion_normalizes_crlf_without_invalidating_tabstop_offsets() {
        let registry = BTreeMap::from([snippet("crlf", "go", "go ${1:name}\n$0", None)]);
        let matched =
            find_snippet_match(&registry, "go", 2, LanguageId::Go).expect("snippet should match");
        let mut doc = EditorDocument::from_text(DocumentId(3), None, LanguageId::Go, "go\r\n");
        let ctx = SnippetContext::from_file(None, 1, "");
        let session = apply_expansion(&mut doc, 8, &matched, 0, &ctx)
            .expect("matched expansion should apply");

        assert!(doc.buffer.text().contains("\r\n"));
        let first = &session.tabstops[0];
        assert_eq!(doc.buffer.slice_chars(first.start_char, first.end_char), "name");
    }

    #[test]
    fn type_then_tab_navigates_to_next_tabstop() {
        let registry = BTreeMap::from([snippet("pair", "pair", "${1:first}/${2:second}/$0", None)]);
        let matched = find_snippet_match(&registry, "pair", 4, LanguageId::PlainText)
            .expect("snippet should match");
        let mut doc = EditorDocument::from_text(DocumentId(4), None, LanguageId::PlainText, "pair");
        let ctx = SnippetContext::from_file(None, 1, "");
        let mut session = apply_expansion(&mut doc, 9, &matched, 0, &ctx)
            .expect("matched expansion should apply");

        // Type "NEW" in the $1 placeholder (replacing "first")
        let cursors_before = doc.cursors.clone();
        doc.insert_text("NEW");
        assert_eq!(doc.buffer.text(), "NEW/second/");
        assert!(session.on_edit(&mut doc, &cursors_before), "on_edit should keep session alive");

        // Tab should navigate to $2, not fall back to indent
        assert_eq!(cycle_snippet_tabstop(&mut session, &mut doc, false), SnippetCycleResult::Moved);
        assert_eq!(session.current, 1);
        let second = session.tabstops[session.current].clone();
        assert_eq!(doc.buffer.slice_chars(second.start_char, second.end_char), "second");
        assert_eq!(doc.primary_cursor().range(), (second.start_char, second.end_char));
    }

    #[test]
    fn offset_shifts_for_subsequent_tabstops_after_typing() {
        let registry =
            BTreeMap::from([snippet("multi", "multi", "${1:aaa}/${2:bbb}/${3:ccc}/$0", None)]);
        let matched = find_snippet_match(&registry, "multi", 5, LanguageId::PlainText)
            .expect("snippet should match");
        let mut doc =
            EditorDocument::from_text(DocumentId(5), None, LanguageId::PlainText, "multi");
        let ctx = SnippetContext::from_file(None, 1, "");
        let mut session = apply_expansion(&mut doc, 10, &matched, 0, &ctx)
            .expect("matched expansion should apply");

        // Initially $2 is at some offset
        let second_before = session.tabstops[1].clone();
        let third_before = session.tabstops[2].clone();

        // Type "XXXXX" (5 chars) in $1, replacing "aaa" (3 chars) -> net +2
        let cursors_before = doc.cursors.clone();
        doc.insert_text("XXXXX");
        assert_eq!(doc.buffer.text(), "XXXXX/bbb/ccc/");
        assert!(session.on_edit(&mut doc, &cursors_before), "on_edit should keep session alive");

        // $2 and $3 should have shifted by +2
        let second_after = session.tabstops[1].clone();
        let third_after = session.tabstops[2].clone();
        assert_eq!(second_after.start_char, second_before.start_char + 2);
        assert_eq!(third_after.start_char, third_before.start_char + 2);

        // Now navigate to $2 - it should still work
        assert_eq!(cycle_snippet_tabstop(&mut session, &mut doc, false), SnippetCycleResult::Moved);
        assert_eq!(session.current, 1);
        assert_eq!(doc.buffer.slice_chars(second_after.start_char, second_after.end_char), "bbb");
    }

    #[test]
    fn stale_session_invalidates_on_unrelated_edit() {
        let registry = BTreeMap::from([snippet("pair", "pair", "${1:first}/${2:second}/$0", None)]);
        let matched = find_snippet_match(&registry, "pair", 4, LanguageId::PlainText)
            .expect("snippet should match");
        let mut doc = EditorDocument::from_text(DocumentId(6), None, LanguageId::PlainText, "pair");
        let ctx = SnippetContext::from_file(None, 1, "");
        let mut session = apply_expansion(&mut doc, 11, &matched, 0, &ctx)
            .expect("matched expansion should apply");

        // Move cursor away from the tabstop and type - this should invalidate
        doc.cursors = vec![Cursor::collapsed(0)];
        let cursors_before = doc.cursors.clone();
        doc.insert_text("prefix ");
        assert_eq!(doc.buffer.text(), "prefix first/second/");
        assert!(!session.on_edit(&mut doc, &cursors_before), "on_edit should invalidate session");

        // Tab should fall back (session is stale)
        assert_eq!(
            cycle_snippet_tabstop(&mut session, &mut doc, false),
            SnippetCycleResult::Fallback
        );
    }

    #[test]
    fn stale_session_invalidates_on_doc_id_change() {
        let registry = BTreeMap::from([snippet("pair", "pair", "${1:first}/${2:second}/$0", None)]);
        let matched = find_snippet_match(&registry, "pair", 4, LanguageId::PlainText)
            .expect("snippet should match");
        let mut doc = EditorDocument::from_text(DocumentId(7), None, LanguageId::PlainText, "pair");
        let ctx = SnippetContext::from_file(None, 1, "");
        let mut session = apply_expansion(&mut doc, 12, &matched, 0, &ctx)
            .expect("matched expansion should apply");

        // Simulate a different document
        let mut other_doc =
            EditorDocument::from_text(DocumentId(99), None, LanguageId::PlainText, "other");

        // Tab should fall back because doc_id doesn't match
        assert_eq!(
            cycle_snippet_tabstop(&mut session, &mut other_doc, false),
            SnippetCycleResult::Fallback
        );
    }

    fn expanded(body: &str) -> (EditorDocument, SnippetSession) {
        let registry = BTreeMap::from([snippet("test", "go", body, None)]);
        let matched = find_snippet_match(&registry, "go", 2, LanguageId::Rust).expect("match");
        let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, "go");
        doc.cursors = vec![Cursor::collapsed(2)];
        let ctx = SnippetContext::from_file(None, 1, "");
        let session = apply_expansion(&mut doc, 42, &matched, 0, &ctx).expect("expansion");
        (doc, session)
    }

    fn edit(doc: &mut EditorDocument, session: &mut SnippetSession, text: &str) {
        let before = doc.cursors.clone();
        doc.insert_text(text);
        assert!(session.on_edit(doc, &before));
    }

    #[test]
    fn mirrors_track_unicode_replacements_typing_and_reverse_navigation() {
        let (mut doc, mut session) = expanded("🌍$2/$1/${1:name}/$2/$0$1");
        assert_eq!(doc.buffer.text(), "🌍/name/name//name");
        assert_eq!(doc.primary_cursor().range(), (2, 6));
        edit(&mut doc, &mut session, "Ж");
        edit(&mut doc, &mut session, "😀");
        assert_eq!(doc.buffer.text(), "🌍/Ж😀/Ж😀//Ж😀");
        assert_eq!(cycle_snippet_tabstop(&mut session, &mut doc, false), SnippetCycleResult::Moved);
        assert_eq!(doc.primary_cursor().head, 1);
        edit(&mut doc, &mut session, "abc");
        assert_eq!(cycle_snippet_tabstop(&mut session, &mut doc, true), SnippetCycleResult::Moved);
        assert_eq!(doc.primary_cursor().range(), (5, 7));
        edit(&mut doc, &mut session, "x");
        assert_eq!(doc.buffer.text(), "🌍abc/x/x/abc/x");
        assert_eq!(cycle_snippet_tabstop(&mut session, &mut doc, false), SnippetCycleResult::Moved);
        assert_eq!(doc.primary_cursor().range(), (1, 4));
        assert_eq!(
            cycle_snippet_tabstop(&mut session, &mut doc, false),
            SnippetCycleResult::Finished
        );
        assert_eq!(doc.primary_cursor().head, doc.buffer.len_chars() - 1);
    }

    #[test]
    fn coincident_empty_fields_preserve_source_order_and_implicit_end() {
        let (mut doc, mut session) = expanded("$2$1$1$2$1");
        edit(&mut doc, &mut session, "aa");
        let before = doc.cursors.clone();
        doc.backspace();
        assert!(session.on_edit(&mut doc, &before));
        assert_eq!(doc.buffer.text(), "aaa");
        assert_eq!(cycle_snippet_tabstop(&mut session, &mut doc, false), SnippetCycleResult::Moved);
        edit(&mut doc, &mut session, "x");
        assert_eq!(doc.buffer.text(), "xaaxa");
        assert_eq!(
            cycle_snippet_tabstop(&mut session, &mut doc, false),
            SnippetCycleResult::Finished
        );
        assert_eq!(doc.primary_cursor().head, 5);
    }

    #[test]
    fn mirrored_edit_undo_redo_and_journal_are_atomic() {
        let (mut doc, mut session) = expanded("${1:x}$1$1");
        doc.take_journal();
        doc.take_pending_syntax_edits();
        edit(&mut doc, &mut session, "🌍x");
        assert_eq!(doc.buffer.text(), "🌍x🌍x🌍x");
        assert_eq!(doc.history.undo_len(), 2);
        let entries = doc.take_journal();
        assert_eq!(
            entries.iter().map(|e| e.start_pos_utf16.character).collect::<Vec<_>>(),
            [0, 4, 3]
        );
        assert_eq!(doc.take_pending_syntax_edits().len(), 3);
        let before = doc.cursors.clone();
        assert!(doc.undo());
        assert!(!session.on_edit(&mut doc, &before));
        assert_eq!(doc.buffer.text(), "xxx");
        assert_eq!(doc.primary_cursor().range(), (0, 1));
        assert!(doc.redo());
        assert_eq!(doc.buffer.text(), "🌍x🌍x🌍x");
        assert_eq!(doc.cursors, before);
    }

    #[test]
    fn unrelated_edits_do_not_change_mirrors() {
        let (mut doc, mut session) = expanded("a$1b$1");
        let before = doc.cursors.clone();
        doc.backspace();
        assert!(!session.on_edit(&mut doc, &before));
        assert_eq!(doc.buffer.text(), "b");

        let (mut doc, mut session) = expanded("${1:x}-$1");
        let before = doc.cursors.clone();
        doc.apply_ops(
            vec![EditOp::insert(3, "!"), EditOp::insert(0, "?")],
            vec![Cursor::collapsed(1)],
            EditGroup::Command,
        );
        assert!(!session.on_edit(&mut doc, &before));
        assert_eq!(doc.buffer.text(), "?x-x!");
    }

    #[test]
    fn coalesced_typing_before_a_linked_group_keeps_navigation() {
        let (mut doc, mut session) = expanded("$1/$2$2");
        for ch in ["a", "b", "c"] {
            edit(&mut doc, &mut session, ch);
        }
        assert_eq!(cycle_snippet_tabstop(&mut session, &mut doc, false), SnippetCycleResult::Moved);
        edit(&mut doc, &mut session, "d");
        assert_eq!(doc.buffer.text(), "abc/dd");
    }

    #[test]
    fn editor_keeps_same_text_replacement_and_stops_on_external_change() {
        let mut state = crate::VsrAppState::new(None, crate::LogBuffer::default()).expect("state");
        state.snippets = BTreeMap::from([snippet("test", "go", "${1:x}-$1", None)]);
        state.new_untitled_tab();
        state.active_doc_mut().expect("editor").insert_text("go");
        assert!(state.handle_snippet_tab(0, false));
        state.active_doc_mut().expect("editor").insert_text("x");
        state.validate_snippet_session(0);
        let doc = state.active_doc_mut().expect("editor");
        let before = doc.cursors.clone();
        doc.insert_text("y");
        state.update_snippet_session_after_edit(0, &before);
        assert_eq!(state.active_doc().expect("editor").buffer.text(), "xy-xy");
        state.active_doc_mut().expect("editor").insert_text("z");
        state.validate_snippet_session(0);
        assert!(state.snippet_session.is_none());
        assert_eq!(state.active_doc().expect("editor").buffer.text(), "xyz-xy");
    }
}
