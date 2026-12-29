//! One debounced, padded viewport for the active text editor. Replacing it
//! drops the reply channel, even when returning to the same file and version.
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use egui::Context;
use tokio::sync::{oneshot, Semaphore};
use vsr_core::{DocumentId, LanguageId, Position};
use vsr_editor::{EditorDocument, TextBuffer};
use vsr_lsp::client::inlay::{Hint, Kind};
use vsr_lsp::{path_to_file_uri, LspError, LspPosition, LspRange, LspStatus, TextDocumentSyncKind};

use super::{position_from_lsp, semantic::MAX_DOCUMENT_BYTES, LspHost, LspSession};

const DEBOUNCE: Duration = Duration::from_millis(260);
const RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(400), Duration::from_millis(1200)];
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
        let mut rows = Vec::new();
        for group in hints.chunk_by(|a, b| a.position.line == b.position.line) {
            let line = group[0].position.line as usize;
            let mut labels = Vec::new();
            let mut details = Vec::new();
            for hint in group {
                let point = Position::new(line, hint.position.character as usize);
                let Some(pos) = position_from_lsp(buffer, point) else { continue };
                let label = contextual_label(buffer, pos, hint);
                details.push(format!("Column {} · {label}", pos.character + 1));
                labels.push(label);
                if labels.len() == MAX_PER_LINE {
                    break;
                }
            }
            if !labels.is_empty() {
                rows.push(Annotation {
                    line,
                    text: labels.join("   ·   "),
                    detail: details.join("\n"),
                });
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

fn wire_range(buffer: &TextBuffer, lines: &Range<usize>) -> LspRange {
    let last = lines.end - 1;
    let units = buffer.char_col_to_utf16_col(last, buffer.line_len_chars(last));
    LspRange {
        start: LspPosition { line: lines.start as u32, character: 0 },
        end: LspPosition { line: last as u32, character: units as u32 },
    }
}

enum Reply {
    ContentModified,
    TimedOut,
    Ready(Hints),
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
    retries: usize,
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
        if !client.supports_inlay_hints_for_file(language) {
            self.inlay.clear();
            return empty;
        }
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
            self.inlay.current = Some(Entry {
                id: doc.id,
                version: doc.version,
                path: path.to_owned(),
                language: doc.language,
                session: session.token.clone(),
                refresh,
                lines,
                retries: 0,
                phase: Phase::Waiting(now + DEBOUNCE),
            });
        }
        let Some(entry) = &mut self.inlay.current else { return empty };
        if let Phase::Pending(rx) = &mut entry.phase {
            entry.phase = match rx.try_recv() {
                Ok(Reply::Ready(result)) => Phase::Done(result),
                // A server can invalidate its own snapshot during indexing.
                // Reschedule on the UI thread so a new viewport, document,
                // session or disabled hints discard the retry as well.
                Ok(Reply::ContentModified) => match RETRY_DELAYS.get(entry.retries) {
                    Some(delay) => {
                        entry.retries += 1;
                        Phase::Waiting(now + *delay)
                    }
                    None => Phase::Done(Hints::default()),
                },
                // A cold server may still be loading the project at the first
                // deadline. Allow one more request without tying up a permit.
                Ok(Reply::TimedOut) if entry.retries == 0 => {
                    entry.retries = RETRY_DELAYS.len();
                    Phase::Waiting(now + Duration::from_secs(1))
                }
                Ok(Reply::TimedOut) => Phase::Done(Hints::default()),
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
        let range = wire_range(&doc.buffer, &entry.lines);
        if range.start == range.end {
            entry.phase = Phase::Done(Hints::default());
            return empty;
        }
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

    #[test]
    fn inlay_range_has_bounded_padding_and_exact_utf16_endpoints() {
        let buffer = TextBuffer::from_text(&"😀x\r\n".repeat(700));
        let lines = window(&buffer, 100..118).unwrap();
        assert_eq!(lines, 68..150);
        assert_eq!(
            wire_range(&buffer, &lines),
            LspRange {
                start: LspPosition { line: 68, character: 0 },
                end: LspPosition { line: 149, character: 3 },
            }
        );
        let last = window(&buffer, 690..701).unwrap();
        assert_eq!(wire_range(&buffer, &last).end, LspPosition { line: 700, character: 0 });
        assert!(window(&buffer, 10..610).is_none());
        assert!(window(&buffer, 700..702).is_none());
        assert!(window(&buffer, 0..0).is_none());
        let buffer = TextBuffer::from_text(&format!("{}\nhi", "x".repeat(MAX_RANGE_BYTES + 1)));
        assert!(window(&buffer, 0..1).is_none());
        assert_eq!(window(&buffer, 1..2), Some(1..2));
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
