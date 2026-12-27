//! Non-blocking async LSP client manager bridging `vsr_lsp::LspClient` to the UI thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use vsr_core::{Diagnostic, LanguageId, LspServerState, Position, Range, TextEdit};
use vsr_editor::TextBuffer;
use vsr_lsp::client::normalize_extended_windows_path;
use vsr_lsp::{
    default_server_for_language, extract_hover_text, find_in_path, path_to_file_uri, LspClient,
    LspCompletionItem, LspDocumentSymbol, LspLocation, LspTextEdit, TextDocumentSyncKind,
};

use crate::state::AsyncMessage;

enum DocumentNotification {
    Open {
        client: Arc<LspClient>,
        uri: String,
        lang: LanguageId,
        version: i32,
        text: String,
    },
    Save {
        client: Arc<LspClient>,
        uri: String,
    },
    Close {
        client: Arc<LspClient>,
        uri: String,
    },
    /// Release dependent requests after previous notifications reached the client writer.
    Flush(tokio::sync::oneshot::Sender<()>),
    /// Full-document sync: send entire text.
    Full {
        client: Arc<LspClient>,
        uri: String,
        version: i32,
        text: String,
    },
    /// Incremental sync: send ranged UTF-16 edits.
    Incremental {
        client: Arc<LspClient>,
        uri: String,
        version: i32,
        changes: Vec<LspTextEdit>,
    },
}

/// Tracks spawned language server clients per language and dispatches async LSP requests.
pub struct LspHost {
    runtime: Arc<Runtime>,
    clients: HashMap<LanguageId, Arc<LspClient>>,
    starting: HashMap<LanguageId, bool>,
    root_path: Option<PathBuf>,
    folders: Vec<(String, String)>,
    tx: mpsc::UnboundedSender<AsyncMessage>,
    repaint_cb: Option<Arc<dyn Fn() + Send + Sync>>,
    next_request_id: AtomicU64,
    // Keep didOpen, edits, saves and close in wire order, even during rapid typing.
    document_tx: mpsc::UnboundedSender<DocumentNotification>,
}

impl LspHost {
    /// Creates an empty LSP host bound to the application Tokio runtime.
    pub fn new(runtime: Arc<Runtime>, tx: mpsc::UnboundedSender<AsyncMessage>) -> Self {
        let (document_tx, mut document_rx) = mpsc::unbounded_channel::<DocumentNotification>();
        runtime.spawn(async move {
            while let Some(notification) = document_rx.recv().await {
                match notification {
                    DocumentNotification::Open { client, uri, lang, version, text } => {
                        let _ = client.did_open(&uri, lang, version, &text).await;
                    }
                    DocumentNotification::Save { client, uri } => {
                        let _ = client.did_save(&uri, None).await;
                    }
                    DocumentNotification::Close { client, uri } => {
                        let _ = client.did_close(&uri).await;
                    }
                    DocumentNotification::Flush(ready) => {
                        let _ = ready.send(());
                    }
                    DocumentNotification::Full { client, uri, version, text } => {
                        let _ = client.did_change(&uri, version, &text).await;
                    }
                    DocumentNotification::Incremental { client, uri, version, changes } => {
                        let _ = client.did_change_incremental_utf16(&uri, version, &changes).await;
                    }
                }
            }
        });
        Self {
            runtime,
            clients: HashMap::new(),
            starting: HashMap::new(),
            root_path: None,
            folders: Vec::new(),
            tx,
            repaint_cb: None,
            next_request_id: AtomicU64::new(1),
            document_tx,
        }
    }

    /// Updates the repaint callback invoked when LSP responses or diagnostics arrive.
    pub fn set_repaint_callback(&mut self, cb: Arc<dyn Fn() + Send + Sync>) {
        self.repaint_cb = Some(cb);
    }

    /// Sets the active workspace root directory and clears stale clients if changed.
    pub fn set_workspace_root(&mut self, root: PathBuf) {
        if self.root_path.as_deref() != Some(root.as_path()) {
            self.shutdown_all();
            self.root_path = Some(root);
        }
    }

    pub(crate) fn set_folders(&mut self, folders: &[(PathBuf, String)]) {
        let next: Vec<_> =
            folders.iter().map(|(path, name)| (path_to_file_uri(path), name.clone())).collect();
        if self.folders != next {
            self.shutdown_all();
            self.folders = next;
        }
    }

    /// Registers an initialized client handed back from background spawn.
    pub fn register_client(&mut self, lang: LanguageId, client: Arc<LspClient>) {
        self.starting.remove(&lang);
        self.clients.insert(lang, client);
    }

    /// Marks a server spawn attempt as failed.
    pub fn mark_failed(&mut self, lang: LanguageId) {
        self.starting.remove(&lang);
    }

    /// Returns whether an active client exists for `lang`.
    pub fn client(&self, lang: LanguageId) -> Option<Arc<LspClient>> {
        self.clients.get(&lang).cloned()
    }

    /// Ensures a language server is spawned for `lang` if available on `PATH`.
    /// Sends `AsyncMessage::LspStateChanged` and `AsyncMessage::LspClientReady` when initialized.
    pub fn ensure_started(&mut self, lang: LanguageId) {
        if self.clients.contains_key(&lang) || self.starting.contains_key(&lang) {
            return;
        }
        let Some(spec) = default_server_for_language(lang) else {
            return;
        };
        if find_in_path(spec.command).is_none() {
            return;
        }
        let Some(root) = self.root_path.clone() else {
            return;
        };

        self.starting.insert(lang, true);
        let root_uri = path_to_file_uri(&root);
        let folders = self.folders.clone();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        let server_name = spec.display_name.to_owned();

        let _ = tx.send(AsyncMessage::LspStateChanged {
            language: lang,
            state: LspServerState::Starting,
        });

        self.runtime.spawn(async move {
            match LspClient::spawn_for_language(lang, &root_uri) {
                Ok(client) => {
                    let client = Arc::new(client);
                    match client.initialize_with_folders(&folders).await {
                        Ok(_) => {
                            let mut diag_rx = client.diagnostics_receiver();
                            let diag_tx = tx.clone();
                            let diag_repaint = repaint.clone();
                            tokio::spawn(async move {
                                while diag_rx.changed().await.is_ok() {
                                    let snapshot = diag_rx.borrow().clone();
                                    let mut updates: Vec<(PathBuf, Vec<Diagnostic>)> = Vec::new();
                                    for (uri, diags) in snapshot {
                                        if let Some(path) = file_uri_to_path(&uri) {
                                            updates.push((path, diags));
                                        }
                                    }
                                    if !updates.is_empty() {
                                        let _ = diag_tx
                                            .send(AsyncMessage::LspDiagnosticsBatch(updates));
                                        if let Some(cb) = &diag_repaint {
                                            cb();
                                        }
                                    }
                                }
                            });

                            let _ = tx.send(AsyncMessage::LspClientReady {
                                language: lang,
                                server_name,
                                client,
                            });
                        }
                        Err(err) => {
                            let _ = tx.send(AsyncMessage::LspStateChanged {
                                language: lang,
                                state: LspServerState::Failed { error: err.to_string() },
                            });
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(AsyncMessage::LspStateChanged {
                        language: lang,
                        state: LspServerState::Failed { error: err.to_string() },
                    });
                }
            }
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Sends `textDocument/didOpen` asynchronously if a server is running for `lang`.
    pub fn did_open(&self, path: &Path, lang: LanguageId, version: i32, text: String) {
        self.did_open_lazy(path, lang, version, || text);
    }

    pub(crate) fn did_open_lazy(
        &self,
        path: &Path,
        lang: LanguageId,
        version: i32,
        content: impl FnOnce() -> String,
    ) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let text = content();
        let uri = path_to_file_uri(path);
        let _ =
            self.document_tx.send(DocumentNotification::Open { client, uri, lang, version, text });
    }

    /// Sends `textDocument/didChange` (full sync) asynchronously if a server is running.
    ///
    /// Notifications are queued in call order so a newer full document cannot be
    /// delivered before an older one. Incremental sync is intentionally not used
    /// without an exact edit journal.
    pub fn did_change(&self, path: &Path, lang: LanguageId, version: i32, text: String) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let notification =
            DocumentNotification::Full { client, uri: path_to_file_uri(path), version, text };
        let _ = self.document_tx.send(notification);
    }

    /// Sends `textDocument/didChange` with incremental ranged edits (UTF-16 positions)
    /// asynchronously if a server is running and advertises incremental sync.
    ///
    /// Falls back to full-document sync if the server does not advertise incremental
    /// sync or if `changes` is empty. Notifications are queued in call order to
    /// preserve version ordering.
    pub fn did_change_incremental(
        &self,
        path: &Path,
        lang: LanguageId,
        version: i32,
        changes: Vec<LspTextEdit>,
        full_text: String,
    ) {
        self.did_change_lazy(path, lang, version, changes, || full_text);
    }

    /// Avoid flattening a rope when the server accepts the journal directly.
    pub(crate) fn did_change_lazy(
        &self,
        path: &Path,
        lang: LanguageId,
        version: i32,
        changes: Vec<LspTextEdit>,
        full_text: impl FnOnce() -> String,
    ) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        let notification = if should_use_incremental_sync(client.sync_kind(), &changes) {
            DocumentNotification::Incremental { client, uri, version, changes }
        } else {
            DocumentNotification::Full { client, uri, version, text: full_text() }
        };
        let _ = self.document_tx.send(notification);
    }

    /// Sends `textDocument/didSave` asynchronously if a server is running.
    pub fn did_save(&self, path: &Path, lang: LanguageId) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        let _ = self.document_tx.send(DocumentNotification::Save { client, uri });
    }

    /// Sends `textDocument/didClose` asynchronously if a server is running.
    pub fn did_close(&self, path: &Path, lang: LanguageId) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        let _ = self.document_tx.send(DocumentNotification::Close { client, uri });
    }

    /// Requests hover text at `pos` for `path`.
    pub fn request_hover(&self, path: &Path, lang: LanguageId, pos: Position) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        let path_owned = path.to_path_buf();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            if let Ok(Some(hover)) = client.hover(&uri, pos).await {
                let text = extract_hover_text(&hover);
                if !text.trim().is_empty() {
                    let _ = tx.send(AsyncMessage::LspHoverReady { path: path_owned, pos, text });
                    if let Some(cb) = &repaint {
                        cb();
                    }
                }
            }
        });
    }

    /// Requests completions at `pos` for `path`.
    pub fn request_completion(&self, path: &Path, lang: LanguageId, pos: Position) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        let path_owned = path.to_path_buf();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            if let Ok(items) = client.completion(&uri, pos).await {
                if !items.is_empty() {
                    let limited: Vec<LspCompletionItem> = items.into_iter().take(40).collect();
                    let _ = tx.send(AsyncMessage::LspCompletionReady {
                        path: path_owned,
                        items: limited,
                    });
                    if let Some(cb) = &repaint {
                        cb();
                    }
                }
            }
        });
    }

    /// Requests go-to-definition at `pos` for `path`.
    pub fn request_goto_definition(&self, path: &Path, lang: LanguageId, pos: Position) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            if let Ok(locations) = client.goto_definition(&uri, pos).await {
                let first: Option<LspLocation> = locations.into_iter().next();
                let _ = tx.send(AsyncMessage::LspGotoDefReady(first));
                if let Some(cb) = &repaint {
                    cb();
                }
            }
        });
    }

    /// Requests document formatting via LSP and returns edits asynchronously.
    pub fn request_formatting(
        &self,
        path: &Path,
        lang: LanguageId,
        tab_size: u32,
        insert_spaces: bool,
    ) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        let path_owned = path.to_path_buf();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            if let Ok(edits) = client.formatting(&uri, tab_size, insert_spaces).await {
                let _ = tx.send(AsyncMessage::LspFormattingReady { path: path_owned, edits });
                if let Some(cb) = &repaint {
                    cb();
                }
            }
        });
    }

    fn allocate_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Requests `textDocument/signatureHelp` and returns the application request ID.
    /// `pos` must already contain a UTF-16 column (see [`position_to_lsp`]).
    pub fn request_signature_help(
        &self,
        path: &Path,
        lang: LanguageId,
        pos: Position,
        document_version: u64,
    ) -> u64 {
        let request_id = self.allocate_request_id();
        let Some(client) = self.client(lang) else {
            let _ = self.tx.send(AsyncMessage::LspSignatureHelpReady {
                request_id,
                path: path.to_path_buf(),
                document_version,
                result: Err(no_running_server_message()),
            });
            return request_id;
        };
        let uri = path_to_file_uri(path);
        let path_owned = path.to_path_buf();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        let (ready, synced) = tokio::sync::oneshot::channel();
        let _ = self.document_tx.send(DocumentNotification::Flush(ready));
        self.runtime.spawn(async move {
            let result = match synced.await {
                Ok(()) => client.signature_help(&uri, pos).await.map_err(|err| err.to_string()),
                Err(_) => Err("Document synchronization stopped".to_owned()),
            };
            let _ = tx.send(AsyncMessage::LspSignatureHelpReady {
                request_id,
                path: path_owned,
                document_version,
                result,
            });
            if let Some(cb) = &repaint {
                cb();
            }
        });
        request_id
    }

    /// Requests `textDocument/references` and returns the application request ID.
    /// `pos` must already contain a UTF-16 column (see [`position_to_lsp`]).
    pub fn request_references(
        &self,
        path: &Path,
        lang: LanguageId,
        pos: Position,
        include_declaration: bool,
        document_version: u64,
    ) -> u64 {
        let request_id = self.allocate_request_id();
        let Some(client) = self.client(lang) else {
            let _ = self.tx.send(AsyncMessage::LspReferencesReady {
                request_id,
                path: path.to_path_buf(),
                document_version,
                result: Err(no_running_server_message()),
            });
            return request_id;
        };
        let uri = path_to_file_uri(path);
        let path_owned = path.to_path_buf();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let result = client
                .references(&uri, pos, include_declaration)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(AsyncMessage::LspReferencesReady {
                request_id,
                path: path_owned,
                document_version,
                result,
            });
            if let Some(cb) = &repaint {
                cb();
            }
        });
        request_id
    }

    /// Requests `textDocument/rename` and returns the application request ID.
    /// `pos` must already contain a UTF-16 column (see [`position_to_lsp`]).
    pub fn request_rename(
        &self,
        path: &Path,
        lang: LanguageId,
        pos: Position,
        new_name: String,
        document_version: u64,
    ) -> u64 {
        let request_id = self.allocate_request_id();
        let Some(client) = self.client(lang) else {
            let _ = self.tx.send(AsyncMessage::LspRenameReady {
                request_id,
                path: path.to_path_buf(),
                document_version,
                new_name,
                result: Err(no_running_server_message()),
            });
            return request_id;
        };
        let uri = path_to_file_uri(path);
        let path_owned = path.to_path_buf();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let result = client.rename(&uri, pos, &new_name).await.map_err(|err| err.to_string());
            let _ = tx.send(AsyncMessage::LspRenameReady {
                request_id,
                path: path_owned,
                document_version,
                new_name,
                result,
            });
            if let Some(cb) = &repaint {
                cb();
            }
        });
        request_id
    }

    /// Requests `textDocument/codeAction` and returns the application request ID.
    /// `range` and `diagnostics` must already contain UTF-16 columns.
    pub fn request_code_action(
        &self,
        path: &Path,
        lang: LanguageId,
        range: Range,
        diagnostics: Vec<Diagnostic>,
        document_version: u64,
    ) -> u64 {
        let request_id = self.allocate_request_id();
        let Some(client) = self.client(lang) else {
            let _ = self.tx.send(AsyncMessage::LspCodeActionReady {
                request_id,
                path: path.to_path_buf(),
                document_version,
                result: Err(no_running_server_message()),
            });
            return request_id;
        };
        let uri = path_to_file_uri(path);
        let path_owned = path.to_path_buf();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let result =
                client.code_action(&uri, range, &diagnostics).await.map_err(|err| err.to_string());
            let _ = tx.send(AsyncMessage::LspCodeActionReady {
                request_id,
                path: path_owned,
                document_version,
                result,
            });
            if let Some(cb) = &repaint {
                cb();
            }
        });
        request_id
    }

    /// Requests `textDocument/documentSymbol` and returns the application request ID.
    pub fn request_document_symbols(
        &self,
        path: &Path,
        lang: LanguageId,
        document_version: u64,
    ) -> u64 {
        let request_id = self.allocate_request_id();
        let Some(client) = self.client(lang) else {
            let _ = self.tx.send(AsyncMessage::LspDocumentSymbolReady {
                request_id,
                path: path.to_path_buf(),
                document_version,
                result: Err(no_running_server_message()),
            });
            return request_id;
        };
        let uri = path_to_file_uri(path);
        let path_owned = path.to_path_buf();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let result = client.document_symbol(&uri).await.map_err(|err| err.to_string());
            let _ = tx.send(AsyncMessage::LspDocumentSymbolReady {
                request_id,
                path: path_owned,
                document_version,
                result,
            });
            if let Some(cb) = &repaint {
                cb();
            }
        });
        request_id
    }

    /// Gracefully shuts down all active language servers on exit or workspace switch.
    pub fn shutdown_all(&mut self) {
        let drained: Vec<_> = self.clients.drain().collect();
        self.starting.clear();
        for (_, client) in drained {
            self.runtime.spawn(async move {
                let _ = client.shutdown().await;
            });
        }
    }
}

fn no_running_server_message() -> String {
    "No running LSP server for this language".to_owned()
}

/// Converts an editor (Unicode scalar) position to the UTF-16 position expected
/// by `vsr_lsp::LspClient`. The returned [`Position`] is a wire-position carrier;
/// its `character` field is a UTF-16 code-unit column, not a scalar column.
pub fn position_to_lsp(buffer: &TextBuffer, pos: Position) -> Option<Position> {
    if pos.line >= buffer.len_lines() || pos.character > buffer.line_len_chars(pos.line) {
        return None;
    }
    Some(Position::new(pos.line, buffer.char_col_to_utf16_col(pos.line, pos.character)))
}

/// Converts a UTF-16 wire position back to an editor position. Invalid lines,
/// out-of-range columns, and columns splitting a surrogate pair are rejected.
pub fn position_from_lsp(buffer: &TextBuffer, pos: Position) -> Option<Position> {
    if pos.line >= buffer.len_lines() {
        return None;
    }
    let max_char_col = buffer.line_len_chars(pos.line);
    let max_utf16_col = buffer.char_col_to_utf16_col(pos.line, max_char_col);
    if pos.character > max_utf16_col {
        return None;
    }
    let char_col = buffer.utf16_col_to_char_col(pos.line, pos.character);
    // The buffer conversion clamps malformed columns. A round trip distinguishes
    // a real boundary from a column in the middle of a surrogate pair.
    if buffer.char_col_to_utf16_col(pos.line, char_col) != pos.character {
        return None;
    }
    Some(Position::new(pos.line, char_col))
}

/// Converts an editor range to a UTF-16 wire range.
pub fn range_to_lsp(buffer: &TextBuffer, range: Range) -> Option<Range> {
    if range.start > range.end {
        return None;
    }
    Some(Range::new(position_to_lsp(buffer, range.start)?, position_to_lsp(buffer, range.end)?))
}

/// Converts a UTF-16 wire range to an editor range, rejecting invalid endpoints.
pub fn range_from_lsp(buffer: &TextBuffer, range: Range) -> Option<Range> {
    let start = position_from_lsp(buffer, range.start)?;
    let end = position_from_lsp(buffer, range.end)?;
    if start > end {
        return None;
    }
    Some(Range::new(start, end))
}

/// Converts a returned location to editor coordinates using the target buffer.
pub fn location_from_lsp(buffer: &TextBuffer, location: &LspLocation) -> Option<LspLocation> {
    Some(LspLocation { uri: location.uri.clone(), range: range_from_lsp(buffer, location.range)? })
}

/// Converts a returned symbol tree to editor coordinates. Invalid symbols are
/// omitted rather than being allowed to reach the UI with wire coordinates.
pub fn document_symbol_from_lsp(
    buffer: &TextBuffer,
    symbol: &LspDocumentSymbol,
) -> Option<LspDocumentSymbol> {
    Some(LspDocumentSymbol {
        name: symbol.name.clone(),
        detail: symbol.detail.clone(),
        kind: symbol.kind,
        range: range_from_lsp(buffer, symbol.range)?,
        selection_range: range_from_lsp(buffer, symbol.selection_range)?,
        children: symbol
            .children
            .iter()
            .filter_map(|child| document_symbol_from_lsp(buffer, child))
            .collect(),
    })
}

fn valid_char_position(buffer: &TextBuffer, pos: Position) -> bool {
    pos.line < buffer.len_lines() && pos.character <= buffer.line_len_chars(pos.line)
}

fn edit_ranges_overlap(a: Range, b: Range) -> bool {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => a.start == b.start,
        (true, false) => b.start <= a.start && a.start <= b.end,
        (false, true) => a.start <= b.start && b.start <= a.end,
        (false, false) => a.start < b.end && b.start < a.end,
    }
}

/// Validates editor-coordinate edits against a buffer before applying them.
/// Reversed, out-of-bounds, overlapping, and same-position insertion edits are
/// rejected instead of being silently clamped.
pub fn validate_char_text_edits(buffer: &TextBuffer, edits: &[TextEdit]) -> Result<(), String> {
    for edit in edits {
        if !valid_char_position(buffer, edit.range.start)
            || !valid_char_position(buffer, edit.range.end)
            || edit.range.start > edit.range.end
        {
            return Err(format!("LSP edit has an invalid range: {}", edit.range.start));
        }
    }
    for (index, edit) in edits.iter().enumerate() {
        if edits[index + 1..].iter().any(|other| edit_ranges_overlap(edit.range, other.range)) {
            return Err("LSP workspace edit contains overlapping edits".to_owned());
        }
    }
    Ok(())
}

/// Applies validated editor-coordinate edits bottom-up without unchecked casts.
pub fn apply_char_text_edits(buffer: &TextBuffer, edits: &[TextEdit]) -> Result<String, String> {
    validate_char_text_edits(buffer, edits)?;
    let mut ordered = edits.to_vec();
    ordered.sort_by(|a, b| {
        b.range.start.cmp(&a.range.start).then_with(|| b.range.end.cmp(&a.range.end))
    });
    let mut out = buffer.text();
    for edit in ordered {
        let start_char = buffer.pos_to_char(edit.range.start);
        let end_char = buffer.pos_to_char(edit.range.end);
        if buffer.char_to_pos(start_char) != edit.range.start
            || buffer.char_to_pos(end_char) != edit.range.end
        {
            return Err("LSP edit does not map to an exact buffer boundary".to_owned());
        }
        let start = buffer.char_to_byte(start_char);
        let end = buffer.char_to_byte(end_char);
        if start > end
            || end > out.len()
            || !out.is_char_boundary(start)
            || !out.is_char_boundary(end)
        {
            return Err("LSP edit maps outside the current buffer".to_owned());
        }
        out.replace_range(start..end, &edit.new_text);
    }
    Ok(out)
}

/// Converts a `file://` URI into a local filesystem `PathBuf`.
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // Normalize extended-length Windows paths (`\\?\` prefix, possibly in
    // forward-slash URI form) to standard drive/UNC paths first.
    let decoded = normalize_extended_windows_path(&percent_decode(rest));
    // Windows drive-letter URIs look like `file:///C:/...`; after stripping
    // `file://` the path starts with `/C:/`, which is not a valid Windows
    // path. Drop the leading slash when it precedes a drive letter (`X:`).
    // Unix absolute paths (`/tmp/...`) and UNC paths (`//server/share` or
    // `server/share` from `file://server/share`) are left untouched.
    let bytes = decoded.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        return Some(PathBuf::from(&decoded[1..]));
    }
    Some(PathBuf::from(decoded))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Applies non-overlapping LSP `TextEdit`s to a string using UTF-16 wire
/// coordinates. Invalid or overlapping edits leave the input unchanged.
pub fn apply_text_edits(text: &str, edits: Vec<TextEdit>) -> String {
    let buffer = TextBuffer::from_text(text);
    let mut converted = Vec::with_capacity(edits.len());
    for edit in &edits {
        let Some(range) = range_from_lsp(&buffer, edit.range) else {
            return text.to_owned();
        };
        converted.push(TextEdit::new(range, edit.new_text.clone()));
    }
    apply_char_text_edits(&buffer, &converted).unwrap_or_else(|_| text.to_owned())
}

/// Determines whether to use incremental sync for a didChange notification.
/// Returns `true` only when the server advertises incremental sync AND there
/// are non-empty changes to send. Otherwise falls back to full-document sync.
fn should_use_incremental_sync(sync_kind: TextDocumentSyncKind, changes: &[LspTextEdit]) -> bool {
    !changes.is_empty() && sync_kind == TextDocumentSyncKind::Incremental
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_and_reloading_without_a_server_never_materializes_full_text() {
        let runtime =
            Arc::new(tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap());
        let (tx, _rx) = mpsc::unbounded_channel();
        let host = LspHost::new(runtime, tx);
        let path = Path::new("large.txt");
        let unused = || panic!("unexpected full document copy");
        host.did_open_lazy(path, LanguageId::PlainText, 1, unused);
        host.did_change_lazy(path, LanguageId::PlainText, 2, vec![], unused);
    }

    #[test]
    fn converts_file_uri_round_trip() {
        let path = file_uri_to_path("file:///tmp/my%20file.rs").expect("decode uri");
        assert_eq!(path, PathBuf::from("/tmp/my file.rs"));
    }

    #[test]
    fn windows_drive_letter_uri_decodes_to_drive_path() {
        let path = file_uri_to_path("file:///C:/Users/Test/my%20file.rs").expect("decode uri");
        assert_eq!(path, PathBuf::from("C:/Users/Test/my file.rs"));
    }

    #[test]
    fn windows_drive_letter_uri_round_trip() {
        let uri = path_to_file_uri(Path::new(r"C:\Users\Test\my file.rs"));
        assert_eq!(uri, "file:///C:/Users/Test/my%20file.rs");
        let path = file_uri_to_path(&uri).expect("decode uri");
        assert_eq!(path, PathBuf::from("C:/Users/Test/my file.rs"));
    }

    #[test]
    fn unc_file_uri_is_preserved() {
        let path = file_uri_to_path("file:////server/share/my%20file.rs").expect("decode uri");
        assert_eq!(path, PathBuf::from("//server/share/my file.rs"));
        let path = file_uri_to_path("file://server/share/my%20file.rs").expect("decode uri");
        assert_eq!(path, PathBuf::from("server/share/my file.rs"));
    }

    #[test]
    fn extended_windows_drive_path_uri_round_trip() {
        let uri = path_to_file_uri(Path::new(r"\\?\C:\Users\Test\my file.rs"));
        assert_eq!(uri, "file:///C:/Users/Test/my%20file.rs");
        let path = file_uri_to_path(&uri).expect("decode uri");
        assert_eq!(path, PathBuf::from("C:/Users/Test/my file.rs"));
    }

    #[test]
    fn extended_windows_unc_path_uri_round_trip() {
        let uri = path_to_file_uri(Path::new(r"\\?\UNC\server\share\my file.rs"));
        assert_eq!(uri, "file:////server/share/my%20file.rs");
        let path = file_uri_to_path(&uri).expect("decode uri");
        assert_eq!(path, PathBuf::from("//server/share/my file.rs"));
    }

    #[test]
    fn uri_with_extended_prefix_decodes_to_standard_path() {
        let path = file_uri_to_path("file:////?/C:/Users/Test/my%20file.rs").expect("decode uri");
        assert_eq!(path, PathBuf::from("C:/Users/Test/my file.rs"));
        let path =
            file_uri_to_path("file:////?/UNC/server/share/my%20file.rs").expect("decode uri");
        assert_eq!(path, PathBuf::from("//server/share/my file.rs"));
    }

    #[test]
    fn utf16_positions_round_trip_and_reject_split_surrogates() {
        let buffer = TextBuffer::from_text("a😀b\n");
        let editor_pos = Position::new(0, 2); // before `b`, after the emoji
        let wire_pos = position_to_lsp(&buffer, editor_pos).expect("valid editor position");
        assert_eq!(wire_pos.character, 3); // `a` = 1, emoji = 2 UTF-16 units
        assert_eq!(position_from_lsp(&buffer, wire_pos), Some(editor_pos));
        assert_eq!(position_from_lsp(&buffer, Position::new(0, 2)), None);
        assert_eq!(position_from_lsp(&buffer, Position::new(4, 0)), None);
    }

    #[test]
    fn char_edits_are_checked_for_overlap() {
        let buffer = TextBuffer::from_text("abcdef");
        let overlapping = vec![
            TextEdit::new(Range::new(Position::new(0, 1), Position::new(0, 3)), "X"),
            TextEdit::new(Range::new(Position::new(0, 2), Position::new(0, 4)), "Y"),
        ];
        assert!(validate_char_text_edits(&buffer, &overlapping).is_err());
        let same_insert = vec![
            TextEdit::insert(Position::new(0, 2), "X"),
            TextEdit::insert(Position::new(0, 2), "Y"),
        ];
        assert!(validate_char_text_edits(&buffer, &same_insert).is_err());
    }

    #[test]
    fn applies_bottom_up_text_edits() {
        let src = "line1\nline2\nline3\n";
        let edits = vec![
            TextEdit {
                range: vsr_core::Range {
                    start: Position { line: 0, character: 0 },
                    end: Position { line: 0, character: 5 },
                },
                new_text: "FIRST".to_owned(),
            },
            TextEdit {
                range: vsr_core::Range {
                    start: Position { line: 2, character: 0 },
                    end: Position { line: 2, character: 5 },
                },
                new_text: "THIRD".to_owned(),
            },
        ];
        assert_eq!(apply_text_edits(src, edits), "FIRST\nline2\nTHIRD\n");
    }

    #[test]
    fn should_use_incremental_sync_requires_incremental_kind_and_non_empty_changes() {
        let edit = LspTextEdit::insert(vsr_lsp::LspPosition { line: 0, character: 0 }, "x");
        // Incremental kind + non-empty changes → incremental
        assert!(should_use_incremental_sync(
            TextDocumentSyncKind::Incremental,
            std::slice::from_ref(&edit)
        ));
        // Full kind → fallback to full sync
        assert!(!should_use_incremental_sync(
            TextDocumentSyncKind::Full,
            std::slice::from_ref(&edit)
        ));
        // None kind → fallback to full sync
        assert!(!should_use_incremental_sync(
            TextDocumentSyncKind::None,
            std::slice::from_ref(&edit)
        ));
        // Incremental kind but empty changes → fallback to full sync
        assert!(!should_use_incremental_sync(TextDocumentSyncKind::Incremental, &[]));
    }
}
