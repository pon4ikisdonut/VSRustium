//! One debounced, padded viewport for the active text editor. Replacing it
//! drops the reply channel, even when returning to the same file and version.
use std::fmt::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use egui::Context;
use tokio::sync::{oneshot, Semaphore};
use vsr_core::{DocumentId, LanguageId, Position};
use vsr_editor::{EditorDocument, TextBuffer};
use vsr_lsp::client::inlay::{Hint, Kind};
use vsr_lsp::{path_to_file_uri, LspError, LspRange, LspStatus, TextDocumentSyncKind};

use super::{position_from_lsp, semantic::MAX_DOCUMENT_BYTES, LspHost, LspSession};

const DEBOUNCE: Duration = Duration::from_millis(260);
const RETRY_DELAYS: [Duration; 4] = [
    Duration::from_millis(400),
    Duration::from_millis(1200),
    Duration::from_millis(2400),
    Duration::from_millis(4800),
];
const PADDING: usize = 32;
const MAX_LINES: usize = 512;
const MAX_RANGE_BYTES: usize = 128 * 1024;
const MAX_PER_LINE: usize = 6;

#[derive(Debug)]
pub(crate) struct Annotation {
    line: usize,
    pub(crate) text: String,
    pub(crate) detail: String,
}

#[derive(Default, Clone, Debug)]
pub(crate) struct Hints(Arc<[Annotation]>);

impl Hints {
    pub(crate) fn at(&self, line: usize) -> Option<&Annotation> {
        self.0.binary_search_by_key(&line, |row| row.line).ok().map(|i| &self.0[i])
    }

    fn decode(buffer: &TextBuffer, hints: &[Hint]) -> Self {
        // The client sorts by wire position. Projection preserves order but a
        // single wire line can cover several editor rows, each with its own cap.
        let mut rows = Vec::<Annotation>::new();
        let mut count = 0;
        for hint in hints {
            let Some(pos) = position_from_lsp(buffer, hint.position.into()) else { continue };
            if let Some(row) = rows.last_mut().filter(|row| row.line == pos.line) {
                if count == MAX_PER_LINE {
                    continue;
                }
                let label = contextual_label(buffer, pos, hint);
                row.text.push_str("   ·   ");
                row.text.push_str(&label);
                let _ = write!(row.detail, "\nColumn {} · {label}", pos.character + 1);
                count += 1;
            } else {
                let label = contextual_label(buffer, pos, hint);
                rows.push(Annotation {
                    line: pos.line,
                    detail: format!("Column {} · {label}", pos.character + 1),
                    text: label,
                });
                count = 1;
            }
        }
        Self(rows.into())
    }
}

// Show the adjacent identifier or literal where it is unambiguous. For a
// complex expression keep the exact column instead of guessing its extent.
fn contextual_label(buffer: &TextBuffer, pos: Position, hint: &Hint) -> String {
    let at = buffer.line_to_char(pos.line) + pos.character;
    let separator = |c: char| !c.is_alphanumeric() && c != '_';
    let label = hint.label.trim();
    match hint.kind {
        Kind::Type => {
            let before = buffer.slice_chars(at.saturating_sub(25), at);
            let name = before.rsplit(separator).next().unwrap_or_default();
            if !name.is_empty() && name.chars().count() <= 24 {
                return format!("{name}: {}", label.trim_start_matches(':').trim());
            }
        }
        Kind::Parameter => {
            let after = buffer.slice_chars(at, at + 25);
            let arg = after.split(separator).next().unwrap_or_default();
            if !arg.is_empty()
                && arg.chars().count() <= 24
                && after[arg.len()..].trim_start().starts_with([',', ')', ']'])
            {
                return format!("{}: {arg}", label.trim_end_matches(':').trim());
            }
        }
    }
    format!("Col {} {label}", pos.character + 1)
}

// A large folded gap or a single huge line must not turn a viewport request
// into a full-file request. Prefer a smaller unpadded window when possible.
fn window(buffer: &TextBuffer, visible: Range<usize>) -> Option<Range<usize>> {
    if visible.is_empty() || visible.end > buffer.len_lines() {
        return None;
    }
    let padded =
        visible.start.saturating_sub(PADDING)..(visible.end + PADDING).min(buffer.len_lines());
    [padded, visible].into_iter().find(|r| {
        r.len() <= MAX_LINES
            && buffer.rope().line_to_byte(r.end) - buffer.line_to_byte(r.start) <= MAX_RANGE_BYTES
    })
}

fn wire_range(buffer: &TextBuffer, lines: &Range<usize>) -> Option<LspRange> {
    if lines.is_empty() || lines.end > buffer.len_lines() {
        return None;
    }
    let start = buffer.line_to_char(lines.start);
    let last = lines.end - 1;
    let mut end = buffer.line_to_char(last) + buffer.line_len_chars(last);
    if lines.end < buffer.len_lines() {
        // The client accepts hints at the endpoint. Keep it before a Ropey
        // separator so the first point on the next row stays out of scope.
        end = end.min(buffer.line_to_char(lines.end) - 1);
    }
    Some(LspRange {
        start: buffer.char_to_lsp(start)?.into(),
        end: buffer.char_to_lsp(end)?.into(),
    })
}

enum Reply {
    ContentModified,
    TimedOut,
    Ready(Hints),
}

// Indexing and a slow response can happen in either order. Charge both
// against the same finite budget. With the client's four-second deadline
// even a sequence of late responses cannot sustain a polling loop.
#[derive(Default)]
struct Retries {
    used: usize,
    timeouts: usize,
}

impl Retries {
    fn after(&mut self, reply: Reply, now: Instant) -> Phase {
        let timeout = match reply {
            Reply::Ready(result) => return Phase::Done(result),
            Reply::ContentModified => false,
            Reply::TimedOut => true,
        };
        let Some(mut delay) = RETRY_DELAYS.get(self.used).copied() else {
            return Phase::Done(Hints::default());
        };
        if timeout {
            if self.timeouts >= 2 {
                return Phase::Done(Hints::default());
            }
            self.timeouts += 1;
            delay = delay.max(Duration::from_secs(1));
        }
        self.used += 1;
        Phase::Waiting(now + delay)
    }
}

enum Phase {
    Waiting(Instant),
    Pending(oneshot::Receiver<Reply>),
    Done(Hints),
}

struct Entry {
    id: DocumentId,
    path: PathBuf,
    language: LanguageId,
    version: u64,
    session: Weak<()>,
    refresh: u64,
    lines: Range<usize>,
    retries: Retries,
    phase: Phase,
}

pub(super) struct Cache {
    current: Option<Entry>,
    permits: Arc<Semaphore>,
}

impl Default for Cache {
    fn default() -> Self {
        Self { current: None, permits: Arc::new(Semaphore::new(2)) }
    }
}

impl Cache {
    pub(super) fn clear(&mut self) {
        self.current = None;
    }

    pub(super) fn remove_path(&mut self, path: &Path) {
        self.current.take_if(|entry| entry.path == path);
    }

    pub(super) fn remove_session(&mut self, session: &LspSession) {
        self.current.take_if(|entry| entry.session.ptr_eq(&session.token));
    }

    pub(super) fn remove_language(&mut self, language: LanguageId) {
        self.current.take_if(|entry| entry.language == language);
    }
}

impl LspHost {
    pub(crate) fn clear_inlay_hints(&mut self) {
        self.inlay.clear();
    }

    /// Called only from the active pane, after didChange has been queued.
    pub(crate) fn inlay_hints(
        &mut self,
        doc: &EditorDocument,
        visible: Range<usize>,
        enabled: bool,
        ctx: &Context,
    ) -> Hints {
        let empty = Hints::default();
        let Some(path) = doc.path.as_deref().filter(|_| {
            enabled
                && !visible.is_empty()
                && visible.end <= doc.buffer.len_lines()
                && (1..=MAX_DOCUMENT_BYTES).contains(&doc.buffer.len_bytes())
        }) else {
            self.inlay.clear();
            return empty;
        };
        let (Some(client), Some(session)) = (
            self.document_client(path, doc.language).filter(|c| {
                c.status() == LspStatus::Ready && c.sync_kind() != TextDocumentSyncKind::None
            }),
            self.document_session(path, doc.language),
        ) else {
            self.inlay.clear();
            return empty;
        };
        let refresh = client.inlay_revision();
        let language = doc.language;
        let now = Instant::now();
        self.inlay.current.take_if(|e| {
            e.id != doc.id
                || e.version != doc.version
                || e.path != path
                || e.language != doc.language
                || !e.session.ptr_eq(&session.token)
                || e.refresh != refresh
                || visible.start < e.lines.start
                || visible.end > e.lines.end
        });
        if self.inlay.current.is_none() {
            let Some(lines) = window(&doc.buffer, visible) else { return empty };
            // Remember a negative selector match too. Register, unregister
            // and refresh all advance the revision in the cache key.
            let supported = path.is_absolute()
                && path.to_str().is_some_and(|s| cfg!(windows) || !s.contains('\\'))
                && client.supports_inlay_hints_for_uri(&path_to_file_uri(path), language);
            self.inlay.current = Some(Entry {
                id: doc.id,
                version: doc.version,
                path: path.to_owned(),
                language: doc.language,
                session: session.token.clone(),
                refresh,
                lines,
                retries: Retries::default(),
                phase: if supported {
                    Phase::Waiting(now + DEBOUNCE)
                } else {
                    Phase::Done(Hints::default())
                },
            });
        }
        let Some(entry) = &mut self.inlay.current else { return empty };
        if let Phase::Pending(rx) = &mut entry.phase {
            entry.phase = match rx.try_recv() {
                // A new viewport, edit, session or disabled hints must cancel
                // the scheduled retry before any worker takes a permit.
                Ok(reply) => entry.retries.after(reply, now),
                Err(oneshot::error::TryRecvError::Closed) => Phase::Done(Hints::default()),
                Err(oneshot::error::TryRecvError::Empty) => return empty,
            };
        }
        match &entry.phase {
            Phase::Done(result) => return result.clone(),
            Phase::Waiting(due) if now < *due => {
                ctx.request_repaint_after(*due - now);
                return empty;
            }
            _ => {}
        }
        let Some(range) = wire_range(&doc.buffer, &entry.lines).filter(|r| r.start != r.end) else {
            entry.phase = Phase::Done(Hints::default());
            return empty;
        };
        let (mut sender, rx) = oneshot::channel();
        entry.phase = Phase::Pending(rx);
        let permits = Arc::clone(&self.inlay.permits);
        let uri = path_to_file_uri(path);
        let buffer = doc.buffer.clone();
        let ctx = ctx.clone();
        self.after_notifications(async move {
            let _permit = tokio::select! {
                permit = permits.acquire_owned() => permit.ok()?,
                _ = sender.closed() => return None,
            };
            let stale = || {
                sender.is_closed()
                    || session.token.strong_count() == 0
                    || client.status() != LspStatus::Ready
                    || client.inlay_revision() != refresh
            };
            if stale() {
                return None;
            }
            let result = client.inlay_hints_for_file(&uri, language, range).await;
            if stale() {
                return None;
            }
            let reply = match result {
                Err(LspError::Rpc { code: -32801, .. }) => Reply::ContentModified,
                Err(LspError::Timeout(_)) => Reply::TimedOut,
                Ok(hints) => Reply::Ready(Hints::decode(&buffer, &hints)),
                // All other failures and empty results stay cached.
                Err(_) => Reply::Ready(Hints::default()),
            };
            if !stale() && sender.send(reply).is_ok() {
                ctx.request_repaint();
            }
            None
        });
        empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_lsp::LspPosition;

    #[test]
    fn inlay_retry_budget_counts_mixed_failures_and_stops_after_repeated_timeouts() {
        use Reply::{ContentModified, TimedOut};
        let now = Instant::now();
        let mut retries = Retries::default();
        for (reply, ms) in
            [(TimedOut, 1000), (ContentModified, 1200), (TimedOut, 2400), (ContentModified, 4800)]
        {
            assert!(
                matches!(retries.after(reply, now), Phase::Waiting(due) if due == now + Duration::from_millis(ms))
            );
        }
        assert!(matches!(retries.after(ContentModified, now), Phase::Done(_)));
        let mut retries = Retries::default();
        for _ in 0..2 {
            assert!(matches!(retries.after(TimedOut, now), Phase::Waiting(_)));
        }
        assert!(matches!(retries.after(TimedOut, now), Phase::Done(_)));
    }

    #[test]
    fn inlay_range_has_bounded_padding_and_exact_utf16_endpoints() {
        let buffer = TextBuffer::from_text(&"😀x\r\n".repeat(700));
        let lines = window(&buffer, 100..118).unwrap();
        assert_eq!(lines, 68..150);
        assert_eq!(
            wire_range(&buffer, &lines).unwrap(),
            LspRange {
                start: LspPosition { line: 68, character: 0 },
                end: LspPosition { line: 149, character: 3 },
            }
        );
        let last = window(&buffer, 690..701).unwrap();
        assert_eq!(
            wire_range(&buffer, &last).unwrap().end,
            LspPosition { line: 700, character: 0 }
        );
        assert!(window(&buffer, 10..610).is_none());
        assert!(window(&buffer, 700..702).is_none());
        assert!(window(&buffer, 0..0).is_none());
        let buffer = TextBuffer::from_text(&format!("{}\nhi", "x".repeat(MAX_RANGE_BYTES + 1)));
        assert!(window(&buffer, 0..1).is_none());
        assert_eq!(window(&buffer, 1..2), Some(1..2));
    }

    #[test]
    fn inlay_range_can_start_and_end_inside_one_wire_line() {
        let buffer = TextBuffer::from_text(&"😀\u{2028}".repeat(700));
        let lines = window(&buffer, 100..118).unwrap();
        assert_eq!(lines, 68..150);
        assert_eq!(
            wire_range(&buffer, &lines).unwrap(),
            LspRange {
                start: LspPosition { line: 0, character: 204 },
                end: LspPosition { line: 0, character: 449 },
            }
        );
        assert!(window(&buffer, 10..610).is_none());
        assert!(wire_range(&buffer, &(0..0)).is_none());
        assert!(wire_range(&buffer, &(700..702)).is_none());
        let text = format!("{}\u{2029}hi", "x".repeat(MAX_RANGE_BYTES + 1));
        let buffer = TextBuffer::from_text(&text);
        assert!(window(&buffer, 0..1).is_none());
        let lines = window(&buffer, 1..2).unwrap();
        assert_eq!(lines, 1..2);
        let range = wire_range(&buffer, &lines).unwrap();
        assert_eq!(range.start, LspPosition { line: 0, character: MAX_RANGE_BYTES as u32 + 2 });
        assert_eq!(range.end.character - range.start.character, 2);
    }

    #[test]
    fn inlay_decode_groups_and_caps_hints_by_editor_row_across_rope_separators() {
        let point = |line, character| LspPosition { line, character };
        let at = |line, character| Hint {
            position: point(line, character),
            label: ": i32".into(),
            kind: Kind::Type,
        };
        for sep in ['\u{2028}', '\u{2029}', '\u{85}', '\u{b}', '\u{c}'] {
            let buffer = TextBuffer::from_text(&format!("a{sep}b\nx\r😀{sep}yz\r\nlast{sep}"));
            for (lines, start, end) in [
                (0..1, point(0, 0), point(0, 1)),
                (1..2, point(0, 2), point(0, 3)),
                (2..4, point(1, 0), point(2, 2)),
                (4..5, point(2, 3), point(2, 5)),
                (5..7, point(3, 0), point(3, 5)),
            ] {
                assert_eq!(wire_range(&buffer, &lines), Some(LspRange { start, end }));
            }
            let mut input: Vec<_> = (0..=MAX_PER_LINE).map(|_| at(0, 1)).collect();
            input.extend([
                at(0, 2),
                at(0, 3),
                at(1, 0),
                at(1, 1),
                at(2, 1),
                at(2, 5),
                at(2, 6),
                at(3, 4),
                at(4, 0),
            ]);
            let hints = Hints::decode(&buffer, &input);
            assert_eq!(hints.at(0).unwrap().detail.lines().count(), MAX_PER_LINE);
            for (line, name) in [(1, "b"), (2, "x")] {
                let detail = &hints.at(line).unwrap().detail;
                assert!(detail.starts_with("Column 1 · "));
                assert!(detail.ends_with(&format!("\nColumn 2 · {name}: i32")));
            }
            assert!(hints.at(3).is_none()); // split surrogate
            assert_eq!(hints.at(4).unwrap().detail, "Column 3 · yz: i32");
            assert_eq!(hints.at(5).unwrap().detail, "Column 5 · last: i32");
            assert!(hints.at(6).is_none()); // invalid wire line
        }
    }

    #[test]
    fn inlay_decode_rejects_split_surrogates_crlf_and_invalid_lines() {
        let buffer = TextBuffer::from_text("😀foo\r\nok");
        let at = |line, character| Hint {
            position: LspPosition { line, character },
            label: ": i32".into(),
            kind: Kind::Type,
        };
        let hints = Hints::decode(&buffer, &[at(0, 1), at(0, 5), at(0, 6), at(1, 3), at(2, 0)]);
        assert_eq!(hints.at(0).unwrap().detail, "Column 5 · foo: i32");
        assert!(hints.at(1).is_none());
        assert!(hints.at(2).is_none());
        let many: Vec<_> = (0..100).map(|_| at(0, 5)).collect();
        assert_eq!(
            Hints::decode(&buffer, &many).at(0).unwrap().detail.lines().count(),
            MAX_PER_LINE
        );
    }
}
