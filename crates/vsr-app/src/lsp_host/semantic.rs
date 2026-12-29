//! Debounced semantic tokens for visible documents. Only the UI owns the cache.
//! Dropping an entry also closes its response channel, including on session reset.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use egui::{Color32, Context};
use tokio::sync::{oneshot, Semaphore};
use vsr_core::{DocumentId, LanguageId, Position};
use vsr_editor::{EditorDocument, TextBuffer};
use vsr_lsp::client::semantic::{Baseline, Legend, Token};
use vsr_lsp::{path_to_file_uri, LspPosition, LspRange, LspStatus, TextDocumentSyncKind};

use super::{LspHost, LspSession};
use crate::theme::ThemePalette;

const DEBOUNCE: Duration = Duration::from_millis(220);
const MAX_DOCUMENTS: usize = 6;
const MAX_STYLES: usize = 512;
pub(crate) const MAX_DOCUMENT_BYTES: usize = 512 * 1024;

#[derive(Debug)]
struct Span {
    start: usize,
    end: usize,
    style: usize,
}

/// Cheap to share between split panes, sticky headers and the minimap.
#[derive(Clone, Default)]
pub(crate) struct Highlights {
    spans: Arc<[Span]>,
    colors: Arc<[Option<Color32>]>,
    pub(crate) request_id: u64,
}

impl Highlights {
    #[cfg(test)]
    pub(crate) fn fixture(
        buffer: &TextBuffer,
        tokens: &[Token],
        colors: &[Option<Color32>],
    ) -> Self {
        let mut highlights = Decoded::from_tokens(buffer, tokens, 1).unwrap().highlights;
        highlights.colors = colors.into();
        highlights
    }

    pub(crate) fn cursor(&self, start: usize) -> Cursor<'_> {
        let first = self.spans.partition_point(|span| span.end <= start);
        Cursor { spans: &self.spans[first..], colors: &self.colors }
    }
}

/// Advance monotonically within a painted line. An explicit clear keeps the
/// lexical foreground, while a gap can still use the syntax theme's overrides.
pub(crate) struct Cursor<'a> {
    spans: &'a [Span],
    colors: &'a [Option<Color32>],
}

impl Cursor<'_> {
    pub(crate) fn at(&mut self, byte: usize) -> Option<&Option<Color32>> {
        while self.spans.first().is_some_and(|s| s.end <= byte) {
            self.spans = &self.spans[1..];
        }
        let span = self.spans.first().filter(|s| s.start <= byte)?;
        self.colors.get(span.style)
    }
}

struct Decoded {
    baseline: Option<Baseline>,
    styles: Vec<Token>,
    palette_revision: Option<u64>,
    highlights: Highlights,
}

impl Decoded {
    /// Walk each token-bearing line once on the worker. Count UTF-16 units on
    /// the wire, preserving absolute UTF-8 offsets from the actual rope (mixed
    /// CRLF, CR and LF included). Never round a split surrogate to a glyph.
    fn from_tokens(buffer: &TextBuffer, tokens: &[Token], request_id: u64) -> Option<Self> {
        let mut spans = Vec::with_capacity(tokens.len());
        let mut styles = Vec::new();
        let mut index = HashMap::new();
        for group in tokens.chunk_by(|a, b| a.line == b.line) {
            // A wire line can span several rope lines. Seek once, then walk
            // the ordered tokens through every scalar except CR and LF.
            let origin = Position::new(group[0].line as usize, group[0].start as usize);
            let first = buffer.lsp_to_char(origin)?;
            let mut chars = buffer.rope().chars_at(first);
            let mut offset = buffer.char_to_byte(first);
            let mut units = group[0].start;
            let mut advance = |target: u32| {
                while units < target {
                    let ch = chars.next()?;
                    if matches!(ch, '\r' | '\n') {
                        return None;
                    }
                    units += ch.len_utf16() as u32;
                    offset += ch.len_utf8();
                }
                (units == target).then_some(offset)
            };
            for &token in group {
                let start = advance(token.start)?;
                let end = advance(token.end)?;
                let style = *index.entry((token.kind, token.modifiers)).or_insert_with(|| {
                    styles.push(token);
                    styles.len() - 1
                });
                if styles.len() > MAX_STYLES {
                    return None;
                }
                spans.push(Span { start, end, style });
            }
        }
        let highlights = Highlights { spans: spans.into(), request_id, ..Default::default() };
        Some(Self { baseline: None, styles, palette_revision: None, highlights })
    }

    /// Theme changes only resolve the bounded style table. Geometry is immutable.
    fn paint(
        &mut self,
        legend: &Legend,
        language: LanguageId,
        palette: &ThemePalette,
    ) -> Highlights {
        if self.palette_revision != Some(palette.revision) {
            self.highlights.colors = self
                .styles
                .iter()
                .map(|&token| {
                    let (kind, modifiers) = legend.style(token)?;
                    palette.server_token_color(language, kind, &modifiers)
                })
                .collect();
            self.palette_revision = Some(palette.revision);
        }
        self.highlights.clone()
    }
}

enum Phase {
    Waiting(Instant, Option<Baseline>),
    Pending(oneshot::Receiver<Option<Decoded>>),
    // Empty, unsupported and failed results do not trigger a request per frame.
    Done(Option<Decoded>),
}

struct Entry {
    id: DocumentId,
    path: PathBuf,
    version: u64,
    language: LanguageId,
    session: Weak<()>,
    refresh: u64,
    phase: Phase,
}

impl Entry {
    fn same_source(&self, doc: &EditorDocument, session: &LspSession, refresh: u64) -> bool {
        self.id == doc.id
            && doc.path.as_ref() == Some(&self.path)
            && self.language == doc.language
            && self.session.ptr_eq(&session.token)
            && self.refresh == refresh
    }
}

pub(super) struct Cache {
    entries: VecDeque<Entry>,
    permits: Arc<Semaphore>,
}

impl Default for Cache {
    fn default() -> Self {
        Self { entries: VecDeque::new(), permits: Arc::new(Semaphore::new(2)) }
    }
}

impl Cache {
    pub(super) fn remove_path(&mut self, path: &Path) {
        self.entries.retain(|e| e.path != path);
    }

    pub(super) fn remove_session(&mut self, session: &LspSession) {
        self.entries.retain(|e| !e.session.ptr_eq(&session.token));
    }

    pub(super) fn remove_language(&mut self, lang: LanguageId) {
        self.entries.retain(|e| e.language != lang);
    }

    fn touch(
        &mut self,
        doc: &EditorDocument,
        path: &Path,
        session: &LspSession,
        refresh: u64,
        now: Instant,
    ) -> &mut Entry {
        let mut entry = self
            .entries
            .iter()
            .position(|e| e.id == doc.id)
            .and_then(|index| self.entries.remove(index))
            .filter(|entry| entry.same_source(doc, session, refresh))
            .unwrap_or_else(|| Entry {
                id: doc.id,
                path: path.to_owned(),
                version: doc.version,
                language: doc.language,
                session: session.token.clone(),
                refresh,
                phase: Phase::Waiting(now + DEBOUNCE, None),
            });
        if entry.version != doc.version {
            // Only reuse validated wire data. Positions and colors belong to
            // the old buffer. Dropping a pending receiver rejects late replies.
            let previous = match &mut entry.phase {
                Phase::Done(Some(decoded)) => decoded.baseline.take(),
                Phase::Waiting(_, base) => base.take(),
                Phase::Pending(_) | Phase::Done(None) => None,
            };
            entry.version = doc.version;
            entry.phase = Phase::Waiting(now + DEBOUNCE, previous);
        }
        self.entries.push_front(entry);
        self.entries.truncate(MAX_DOCUMENTS);
        &mut self.entries[0]
    }
}

fn eligible(doc: &EditorDocument, palette: &ThemePalette) -> bool {
    palette.semantic_enabled
        && doc.path.is_some()
        && (1..=MAX_DOCUMENT_BYTES).contains(&doc.buffer.len_bytes())
}

// Split panes, pinned headers and the minimap share the same document cache.
// Query its bounded extent once per revision, independently of scrolling.
// EOF may lie on a different line in the editor and on the wire.
fn document_range(buffer: &TextBuffer) -> Option<LspRange> {
    if !(1..=MAX_DOCUMENT_BYTES).contains(&buffer.len_bytes()) {
        return None;
    }
    let end = buffer.char_to_lsp(buffer.len_chars())?.into();
    Some(LspRange { start: LspPosition::default(), end })
}

impl LspHost {
    /// Called after draining this frame's edit journal and queuing didChange.
    /// Never wait for the wire or hold a mutable document across a request.
    pub(crate) fn semantic_tokens(
        &mut self,
        doc: &EditorDocument,
        palette: &ThemePalette,
        ctx: &Context,
    ) -> Highlights {
        if !eligible(doc, palette) {
            self.semantic.entries.retain(|entry| entry.id != doc.id);
            return Highlights::default();
        }
        let Some(path) = doc.path.as_deref() else { return Highlights::default() };
        let (Some(client), Some(session)) =
            (self.document_client(path, doc.language), self.document_session(path, doc.language))
        else {
            return Highlights::default();
        };
        let Some(legend) = client.semantic_legend() else { return Highlights::default() };
        if client.status() != LspStatus::Ready || client.sync_kind() == TextDocumentSyncKind::None {
            return Highlights::default();
        }

        let now = Instant::now();
        let refresh = client.semantic_revision();
        let entry = self.semantic.touch(doc, path, &session, refresh, now);
        if let Phase::Pending(rx) = &mut entry.phase {
            entry.phase = match rx.try_recv() {
                Ok(result) => Phase::Done(result),
                Err(oneshot::error::TryRecvError::Closed) => Phase::Done(None),
                Err(oneshot::error::TryRecvError::Empty) => return Highlights::default(),
            };
        }
        let mut previous = match &mut entry.phase {
            Phase::Done(Some(decoded)) => return decoded.paint(legend, doc.language, palette),
            Phase::Waiting(due, _) if now < *due => {
                ctx.request_repaint_after(*due - now);
                return Highlights::default();
            }
            Phase::Waiting(_, base) => base.take(),
            _ => return Highlights::default(),
        };

        let (mut sender, rx) = oneshot::channel();
        entry.phase = Phase::Pending(rx);
        let permits = Arc::clone(&self.semantic.permits);
        let request_id = self.allocate_request_id();
        let uri = path_to_file_uri(path);
        let buffer = doc.buffer.clone();
        let ctx = ctx.clone();
        let palette = palette.clone();
        self.after_notifications(async move {
            let _permit = tokio::select! {
                permit = permits.acquire_owned() => permit.ok()?,
                _ = sender.closed() => return None,
            };
            let stale = || {
                sender.is_closed()
                    || session.token.strong_count() == 0
                    || client.status() != LspStatus::Ready
                    || client.semantic_revision() != refresh
            };
            let decoded = loop {
                if stale() {
                    return None;
                }
                let result = if client.semantic_legend()?.supports_full() {
                    client.semantic_tokens(&uri, previous.as_ref()).await
                } else {
                    client.semantic_tokens_range(&uri, document_range(&buffer)?).await
                };
                if stale() {
                    return None;
                }
                if let Ok(set) = result {
                    let buffer = buffer.clone();
                    let decoded = tokio::task::spawn_blocking(move || {
                        let id = if set.tokens.is_empty() { 0 } else { request_id };
                        let mut decoded = Decoded::from_tokens(&buffer, &set.tokens, id)?;
                        decoded.baseline = set.baseline;
                        Some(decoded)
                    })
                    .await
                    .ok()
                    .flatten();
                    if let Some(mut decoded) = decoded {
                        decoded.paint(client.semantic_legend()?, session.language, &palette);
                        break Some(decoded);
                    }
                }
                // Retry a failed delta once, including a structurally valid
                // stream that splits a surrogate or exceeds our style limit.
                if previous.take().is_none() {
                    break None;
                }
            };
            if !stale() && sender.send(decoded).is_ok() {
                ctx.request_repaint();
            }
            None
        });
        Highlights::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_config::ColorTheme;

    fn span(line: u32, start: u32, end: u32) -> Token {
        Token { line, start, end, kind: 0, modifiers: 0 }
    }

    #[test]
    fn semantic_document_range_ends_at_the_exact_utf16_eof() {
        for (text, line, character) in [
            ("😀a\u{301}", 0, 4),
            ("a\r\n😀e\u{301}foo", 1, 7),
            ("a\r\n😀\r\n", 2, 0),
            ("\r\n\n\r😀", 3, 2),
            ("\r", 1, 0),
            ("\n\n", 2, 0),
        ] {
            let range = document_range(&TextBuffer::from_text(text)).unwrap();
            assert_eq!(range.start, LspPosition::default());
            assert_eq!(range.end, LspPosition { line, character }, "{text:?}");
        }
        assert!(document_range(&TextBuffer::new()).is_none());
        let boundary = "😀".repeat(MAX_DOCUMENT_BYTES / 4);
        let range = document_range(&TextBuffer::from_text(&boundary)).unwrap();
        assert_eq!(range.end.character as usize, MAX_DOCUMENT_BYTES / 2);
        assert!(document_range(&TextBuffer::from_text(&(boundary + "x"))).is_none());
    }

    #[test]
    fn semantic_offsets_and_range_follow_wire_lines_across_rope_separators() {
        for sep in ['\u{2028}', '\u{2029}', '\u{85}', '\u{b}', '\u{c}'] {
            let text = format!("a{sep}b\nx\r😀{sep}yz\r\nlast{sep}");
            let buffer = TextBuffer::from_text(&text);
            assert_eq!(document_range(&buffer).unwrap().end, LspPosition { line: 3, character: 5 });
            let tokens = [
                span(0, 0, 1),
                span(0, 2, 3),
                span(1, 0, 1),
                span(2, 0, 4),
                span(2, 4, 5),
                span(3, 0, 4),
            ];
            let decoded = Decoded::from_tokens(&buffer, &tokens, 9).unwrap();
            let slices: Vec<_> =
                decoded.highlights.spans.iter().map(|s| &text[s.start..s.end]).collect();
            let across = format!("😀{sep}y");
            assert_eq!(slices, ["a", "b", "x", across.as_str(), "z", "last"]);
            let sparse = Decoded::from_tokens(&buffer, &[span(2, 3, 5)], 10).unwrap();
            let target = &sparse.highlights.spans[0];
            assert_eq!(&text[target.start..target.end], "yz");
            for invalid in [
                span(0, 2, 4), // LF
                span(1, 0, 2), // CR
                span(2, 1, 2), // split surrogate
                span(2, 4, 6), // CRLF
                span(4, 0, 1), // editor row only
            ] {
                assert!(Decoded::from_tokens(&buffer, &[invalid], 9).is_none());
            }
        }
    }

    #[test]
    fn semantic_offsets_preserve_mixed_endings_surrogates_and_combining_marks() {
        let text = "😀a\u{301}б\r\n\t𐐀abc\nЖ\r😀е\u{301}x";
        let buffer = TextBuffer::from_text(text);
        let tokens = [
            span(0, 0, 2),
            span(0, 2, 4),
            span(0, 4, 5),
            span(1, 1, 3),
            span(1, 3, 6),
            span(2, 0, 1),
            span(3, 2, 4),
            span(3, 4, 5),
        ];
        let decoded = Decoded::from_tokens(&buffer, &tokens, 7).unwrap();
        let slices: Vec<_> =
            decoded.highlights.spans.iter().map(|s| &text[s.start..s.end]).collect();
        assert_eq!(slices, ["😀", "a\u{301}", "б", "𐐀", "abc", "Ж", "е\u{301}", "x"]);
        assert_eq!(decoded.styles.len(), 1);
        for invalid in [span(0, 0, 1), span(0, 1, 3), span(0, 4, 6), span(1, 0, 7), span(4, 0, 1)] {
            assert!(Decoded::from_tokens(&buffer, &[invalid], 7).is_none());
        }
    }

    #[test]
    fn foreground_cursor_distinguishes_clears_from_gaps_and_handles_wrapped_rows() {
        let buffer = TextBuffer::from_text("😀 face_a b");
        let tokens = [span(0, 3, 9), Token { modifiers: 1, ..span(0, 10, 11) }];
        let result = Highlights::fixture(&buffer, &tokens, &[Some(Color32::RED), None]);
        let mut row = result.cursor(7);
        assert_eq!(row.at(7), Some(&Some(Color32::RED)));
        assert_eq!(row.at(10), Some(&Some(Color32::RED)));
        assert_eq!(row.at(11), None);
        assert_eq!(row.at(12), Some(&None));
        assert_eq!(row.at(13), None);
    }

    fn doc() -> EditorDocument {
        EditorDocument::from_text(DocumentId(1), Some("test.rs".into()), LanguageId::Rust, "abc")
    }

    #[test]
    fn skip_empty_oversized_disabled_and_untitled_documents() {
        let mut doc = doc();
        let mut palette = ThemePalette::from_theme(&ColorTheme::dark_modern());
        assert!(eligible(&doc, &palette));
        palette.semantic_enabled = false;
        assert!(!eligible(&doc, &palette));
        palette.semantic_enabled = true;
        doc.buffer = TextBuffer::new();
        assert!(!eligible(&doc, &palette));
        doc.buffer = TextBuffer::from_text(&"é".repeat(MAX_DOCUMENT_BYTES / 2 + 1));
        assert!(!eligible(&doc, &palette));
        doc.buffer = TextBuffer::from_text("abc");
        doc.path = None;
        assert!(!eligible(&doc, &palette));
    }

    #[test]
    fn cache_debounces_edits_rejects_late_results_and_negative_caches_failures() {
        let mut doc = doc();
        let path = doc.path.clone().unwrap();
        let owner = Arc::new(());
        let session = LspSession { language: doc.language, slot: 0, token: Arc::downgrade(&owner) };
        let mut cache = Cache::default();
        let now = Instant::now();
        let later = now + Duration::from_millis(40);
        let first = cache.touch(&doc, &path, &session, 0, now);
        assert!(matches!(first.phase, Phase::Waiting(due, None) if due == now + DEBOUNCE));
        let same = cache.touch(&doc, &path, &session, 0, later);
        assert!(matches!(same.phase, Phase::Waiting(due, None) if due == now + DEBOUNCE));
        let (tx, rx) = oneshot::channel();
        same.phase = Phase::Pending(rx);
        doc.insert_text("x");
        let edited = cache.touch(&doc, &path, &session, 0, later);
        assert!(tx.is_closed(), "an old response must have no path back to the renderer");
        assert!(matches!(edited.phase, Phase::Waiting(due, None) if due == later + DEBOUNCE));
        edited.phase = Phase::Done(None);
        assert!(matches!(
            cache.touch(&doc, &path, &session, 0, later + DEBOUNCE).phase,
            Phase::Done(None)
        ));
        let refreshed = cache.touch(&doc, &path, &session, 1, later);
        assert!(matches!(refreshed.phase, Phase::Waiting(_, None)));
        refreshed.phase = Phase::Done(None);
        let other = Arc::new(());
        let restarted =
            LspSession { language: doc.language, slot: 0, token: Arc::downgrade(&other) };
        let new = cache.touch(&doc, &path, &restarted, 1, later);
        assert!(matches!(new.phase, Phase::Waiting(_, None)));
        new.phase = Phase::Done(None);
        doc.path = Some("other.rs".into());
        let new_path = doc.path.clone().unwrap();
        assert!(matches!(
            cache.touch(&doc, &new_path, &restarted, 1, later).phase,
            Phase::Waiting(_, None)
        ));
        cache.remove_path(&new_path);
        assert!(cache.entries.is_empty());
        for id in 1..=(MAX_DOCUMENTS + 2) {
            doc.id = DocumentId(id as u64);
            cache.touch(&doc, &new_path, &restarted, 1, later);
        }
        assert_eq!(cache.entries.len(), MAX_DOCUMENTS);
        assert!(!cache.entries.iter().any(|e| e.id == DocumentId(1)));
        cache.remove_language(LanguageId::Rust);
        assert!(cache.entries.is_empty());
    }
}
