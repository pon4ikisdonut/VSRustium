//! One explicit, version-bound snapshot. Dropping the picker cancels the RPC,
//! including when the same file is immediately selected again.
use super::{journal_to_wire, range_from_lsp, semantic::MAX_DOCUMENT_BYTES, LspSession};
use crate::state::definition::rust::{Review, Targets};
use crate::state::{TabContent, VsrAppState};
use crate::ui::review::text;
use egui::Context;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use vsr_core::{DocumentId, NotificationLevel, Position};
use vsr_lsp::{path_to_file_uri, LspError, LspStatus, TextDocumentSyncKind};

const TIMEOUT: &str = "Code Lens request timed out. Try again when the server is ready.";
const LIMIT: Duration = Duration::from_secs(9);

#[derive(Default)]
pub(crate) struct Rows {
    pub(crate) items: Vec<(Position, String, Option<Targets>)>,
    pub(crate) skipped: usize,
}

type Reply = Result<Rows, &'static str>;

pub(crate) struct Picker {
    pub(super) session: LspSession,
    source: PathBuf,
    version: (DocumentId, u64),
    review: Option<Review>,
    deadline: Instant,
    cancel: Option<oneshot::Sender<()>>,
    rx: oneshot::Receiver<Reply>,
    pub(crate) selected: usize,
    pub(crate) rows: Option<Reply>,
}

impl Picker {
    fn current(&self, state: &VsrAppState) -> bool {
        state.active_doc().is_some_and(|doc| {
            doc.path.as_ref() == Some(&self.source)
                && (doc.id, doc.version) == self.version
                && doc.language == self.session.language
                && !doc.has_journal()
        }) && state.lsp_host.definition_current(&self.session, &self.source)
            && self.review.as_ref().is_none_or(|review| {
                state.rust_reference_scope(&self.session, &self.source, &review.root)
            })
    }

    fn poll(&mut self, ctx: &Context) {
        if self.rows.is_some() {
            return;
        }
        let left = self.deadline.saturating_duration_since(Instant::now());
        let reply = if left.is_zero() {
            Err(TIMEOUT)
        } else {
            match self.rx.try_recv() {
                Ok(reply) => reply,
                Err(oneshot::error::TryRecvError::Closed) => Err("Code Lens request interrupted."),
                Err(oneshot::error::TryRecvError::Empty) => {
                    ctx.request_repaint_after(left);
                    return;
                }
            }
        };
        self.cancel = None;
        self.rows = Some(reply);
        // The centered modal changes height when it replaces the spinner with
        // rows. Let egui lay out the resolved list once at the new origin.
        ctx.request_repaint();
    }
}

impl VsrAppState {
    pub(crate) fn rust_reference_scope(
        &self,
        session: &LspSession,
        source: &std::path::Path,
        root: &std::path::Path,
    ) -> bool {
        let host = &self.lsp_host;
        session.language == vsr_core::LanguageId::Rust
            && host.local_trusted
            && !self.remote.is_mounted()
            && super::trust::current(self, host.review_generation)
            && host.active_container_language() != Some(session.language)
            && host
                .document_client(source, session.language)
                .is_some_and(|c| c.supports_rust_reference_lenses())
            && self
                .folders
                .iter()
                .map(|(root, _)| root)
                .filter(|r| source.starts_with(r))
                .max_by_key(|r| r.components().count())
                .is_some_and(|r| r == root)
    }

    pub(crate) fn request_code_lenses(&mut self, ctx: &Context) {
        self.lens_picker = None;
        if let Err(message) = self.start_code_lenses(ctx) {
            self.toast(NotificationLevel::Info, message);
        }
    }

    fn start_code_lenses(&mut self, ctx: &Context) -> Result<(), &'static str> {
        const FILE: &str = "Select a file open in the local editor.";
        const SERVER: &str =
            "Code Lenses require a running local language server with UTF-16 Code Lens support.";
        let tab = self.active_tab.ok_or(FILE)?;
        let doc = self.active_doc().ok_or(FILE)?;
        let path = doc
            .path
            .as_deref()
            .filter(|p| {
                p.is_absolute() && p.to_str().is_some_and(|s| cfg!(windows) || !s.contains('\\'))
            })
            .ok_or(FILE)?;
        if doc.buffer.len_bytes() > MAX_DOCUMENT_BYTES {
            return Err("Code Lenses support documents up to 512 KiB.");
        }
        let client = self
            .lsp_host
            .document_client(path, doc.language)
            .filter(|c| {
                c.status() == LspStatus::Ready
                    && c.sync_kind() != TextDocumentSyncKind::None
                    && c.supports_code_lens()
            })
            .ok_or(SERVER)?;
        let session = self.lsp_host.document_session(path, doc.language).ok_or(SERVER)?;
        let source = path.to_owned();
        let uri = path_to_file_uri(path);
        let wire = i32::try_from(doc.version)
            .map_err(|_| "Reopen the document to reset its LSP version.")?;
        let review = if client.supports_rust_reference_lenses() {
            Some(
                Review::capture(self, &session, &source)
                    .ok_or("Review local Rust language server trust again.")?,
            )
        } else {
            None
        };
        let Some(TabContent::Editor(doc)) =
            self.tabs.iter_mut().find(|t| t.id == tab).map(|t| &mut t.content)
        else {
            return Err(FILE);
        };
        if doc.has_journal() {
            self.lsp_host.did_change_lazy(
                &source,
                doc.language,
                wire,
                journal_to_wire(doc.take_journal()),
                || doc.buffer.text(),
            );
        }
        let buffer = doc.buffer.clone();
        let version = (doc.id, doc.version);
        let scope = review.as_ref().map(|r| r.scope());
        let (tx, rx) = oneshot::channel();
        let (cancel, stopped) = oneshot::channel();
        let token = session.token.clone();
        let deadline = Instant::now() + LIMIT;
        self.lens_picker = Some(Picker {
            source,
            version,
            review,
            session,
            deadline,
            cancel: Some(cancel),
            rx,
            selected: 0,
            rows: None,
        });
        self.hover_popup = None;
        self.completion_popup = Default::default();
        self.signature_help = None;
        let ctx = ctx.clone();
        self.lsp_host.after_notifications(async move {
            if tx.is_closed() || token.strong_count() == 0 || Instant::now() >= deadline {
                return None;
            }
            let valid = |r: vsr_lsp::LspRange| {
                token.strong_count() > 0 && range_from_lsp(&buffer, r.into()).is_some()
            };
            let result = client.code_lenses(&uri, valid, stopped).await;
            if tx.is_closed() || token.strong_count() == 0 {
                return None;
            }
            let reply = match result {
                Ok(report) => {
                    let items = report
                        .titles
                        .into_iter()
                        .filter_map(|lens| {
                            let pos = range_from_lsp(&buffer, lens.range.into())?.start;
                            let targets = match lens.references {
                                Some(references) => Some(scope.as_ref()?.filter(references)),
                                None => None,
                            };
                            Some((pos, text(&lens.title).into_owned(), targets))
                        })
                        .collect();
                    Ok(Rows { items, skipped: report.skipped })
                }
                Err(LspError::Timeout(_)) => Err(TIMEOUT),
                Err(LspError::FrameTooLarge { .. } | LspError::Protocol(_)) => {
                    Err("Invalid or oversized Code Lens response (256 entries, 256 KiB maximum).")
                }
                Err(LspError::Rpc { code: -32801, .. }) => {
                    Err("The document changed. Request Code Lenses again.")
                }
                Err(_) => Err("The language server could not provide Code Lenses."),
            };
            if tx.send(reply).is_ok() {
                ctx.request_repaint();
            }
            None
        });
        Ok(())
    }

    pub(crate) fn poll_code_lenses(&mut self, ctx: &Context) {
        if let Some(mut picker) = self.lens_picker.take().filter(|p| p.current(self)) {
            picker.poll(ctx);
            self.lens_picker = Some(picker);
        }
    }

    pub(crate) fn go_to_lens(&mut self, index: usize) {
        let Some(picker) = self.lens_picker.take().filter(|p| p.current(self)) else { return };
        let Some(Ok(rows)) = picker.rows else { return };
        let Some((pos, _, targets)) = rows.items.into_iter().nth(index) else { return };
        if let Some(targets) = targets {
            let Some(review) = picker.review else { return };
            let request = self.lsp_host.allocate_request_id();
            self.open_rust_references(review, picker.session, targets, request);
        } else {
            self.jump_to(self.active_tab, pos);
        }
    }
}
