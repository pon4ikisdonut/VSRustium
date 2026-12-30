//! Non-blocking async LSP client manager bridging `vsr_lsp::LspClient` to the UI thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use tokio::runtime::Runtime;
use tokio::sync::{mpsc, oneshot};
use vsr_core::{Diagnostic, LanguageId, LspServerState, Position, Range, TextEdit};
use vsr_editor::{EditorDocument, TextBuffer};
use vsr_lsp::{
    default_server_for_language, extract_hover_text, find_in_path, path_to_file_uri, LspClient,
    LspDocumentSymbol, LspLocation, LspTextEdit, TextDocumentSyncKind,
};

use crate::state::{AsyncMessage, TabContent, VsrAppState};

pub(crate) mod completion;
mod container;
pub(crate) mod inlay;
mod journal;
pub(crate) use journal::journal_to_wire;
pub(crate) mod lens;
mod lifecycle;
mod routing;
pub(crate) mod trust;
use routing::{Routes, ServerKey};
pub(crate) mod semantic;
#[cfg(test)]
mod sessions;

type Repaint = Arc<dyn Fn() + Send + Sync>;

/// A single server launch, including initialization. Only the host owns its
/// lifetime. Responses queued before a folder change cannot revive that server.
#[derive(Clone)]
pub struct LspSession {
    pub(crate) language: LanguageId,
    slot: usize,
    token: Weak<()>,
}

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
    clients: HashMap<ServerKey, Arc<LspClient>>,
    sessions: HashMap<ServerKey, Arc<()>>,
    // Dropping the sender wakes a cold launch before it has a published client.
    starting: HashMap<ServerKey, oneshot::Sender<()>>,
    routes: Routes,
    local_trusted: bool,
    review_generation: u64,
    documents: HashMap<PathBuf, LanguageId>,
    // A failed or detached container session must not start a local process.
    // Keep this preference in this window, scoped to one canonical root.
    container_languages: HashMap<PathBuf, LanguageId>,
    semantic: semantic::Cache,
    inlay: inlay::Cache,
    diagnostic_owners: HashMap<PathBuf, ServerKey>,
    root_path: Option<PathBuf>,
    folders: Vec<(String, String)>,
    tx: mpsc::UnboundedSender<AsyncMessage>,
    repaint_cb: Arc<OnceLock<Repaint>>,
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
            sessions: HashMap::new(),
            starting: HashMap::new(),
            routes: Routes::default(),
            local_trusted: false,
            review_generation: 0,
            documents: HashMap::new(),
            container_languages: HashMap::new(),
            semantic: semantic::Cache::default(),
            inlay: inlay::Cache::default(),
            diagnostic_owners: HashMap::new(),
            root_path: None,
            folders: Vec::new(),
            tx,
            repaint_cb: Arc::default(),
            next_request_id: AtomicU64::new(1),
            document_tx,
        }
    }

    /// Updates the repaint callback invoked when LSP responses or diagnostics arrive.
    pub fn set_repaint_callback(&mut self, cb: Arc<dyn Fn() + Send + Sync>) {
        // A file opened from the command line can launch a server before
        // eframe has installed the first callback.
        if self.repaint_cb.set(Arc::clone(&cb)).is_err() {
            self.repaint_cb = Arc::new(OnceLock::from(cb));
        }
    }

    /// Sets the active workspace root directory and clears stale clients if changed.
    pub fn set_workspace_root(&mut self, root: PathBuf) {
        if self.root_path.as_ref() != Some(&root) {
            self.shutdown_all();
            self.local_trusted = false;
            self.review_generation = self.review_generation.wrapping_add(1);
            self.folders.clear();
            self.routes = Routes::default();
            self.root_path = Some(root);
        }
    }

    fn set_folders(&mut self, folders: &[(PathBuf, String)]) -> bool {
        let next: Vec<_> =
            folders.iter().map(|(path, name)| (path_to_file_uri(path), name.clone())).collect();
        let root = folders.first().map(|(path, _)| path);
        if self.folders == next && self.root_path.as_ref() == root {
            return false;
        }
        // A label change restarts the server but does not expand its scope.
        // Compare native paths, never URI strings or display labels.
        if !self.routes.same_roots(folders) {
            self.local_trusted = false;
        }
        self.review_generation = self.review_generation.wrapping_add(1);
        self.shutdown_all();
        self.root_path = root.cloned();
        self.folders = next;
        self.routes = Routes::new(folders);
        true
    }

    #[cfg(test)]
    fn session(&self, language: LanguageId) -> Option<LspSession> {
        self.session_at((language, 0))
    }

    /// Check on the UI thread: the workspace can switch after a send succeeds.
    /// Advanced pickers use monotonic request IDs, cleared on a workspace switch.
    pub(crate) fn accepts(&self, msg: &AsyncMessage) -> bool {
        let session = match msg {
            AsyncMessage::LspStateChanged { session, .. }
            | AsyncMessage::LspClientReady { session, .. }
            | AsyncMessage::LspDiagnosticsBatch { session, .. }
            | AsyncMessage::LspHoverReady { session, .. }
            | AsyncMessage::LspCompletionReady { session, .. }
            | AsyncMessage::LspGotoDefReady { session, .. }
            | AsyncMessage::LspFormattingReady { session, .. } => session,
            _ => return true,
        };
        match msg {
            AsyncMessage::LspHoverReady { path, .. }
            | AsyncMessage::LspCompletionReady { path, .. }
            | AsyncMessage::LspGotoDefReady { path, .. }
            | AsyncMessage::LspFormattingReady { path, .. }
                if !self.tracks(path, session.language) || !self.owns(session, path) =>
            {
                return false
            }
            _ => {}
        }
        if self
            .sessions
            .get(&session.key())
            .is_some_and(|active| session.token.ptr_eq(&Arc::downgrade(active)))
        {
            return true;
        }
        if let AsyncMessage::LspClientReady { client, .. } = msg {
            self.stop_client(Arc::clone(client));
        }
        false
    }

    fn stop_client(&self, client: Arc<LspClient>) {
        self.runtime.spawn(async move {
            let _ = client.shutdown().await;
        });
    }

    /// Returns whether an active client exists for `lang`.
    pub fn client(&self, lang: LanguageId) -> Option<Arc<LspClient>> {
        self.clients.get(&(lang, 0)).cloned()
    }

    pub(crate) fn tracks(&self, path: &Path, lang: LanguageId) -> bool {
        self.documents.get(path) == Some(&lang)
    }

    pub(crate) fn document_client(&self, path: &Path, lang: LanguageId) -> Option<Arc<LspClient>> {
        if !self.tracks(path, lang) {
            return None;
        }
        self.client_for(path, lang).filter(|client| client.accepts_document(path))
    }

    /// Ensures a language server is spawned for `lang` if available on `PATH`.
    pub fn ensure_started(&mut self, lang: LanguageId) {
        self.launch(lang, None);
    }

    fn launch(&mut self, lang: LanguageId, container: Option<crate::containers::language::Launch>) {
        self.launch_at((lang, 0), container);
    }

    fn begin_launch(&mut self, key: ServerKey) -> (LspSession, oneshot::Receiver<()>) {
        let token = Arc::downgrade(self.sessions.entry(key).or_default());
        let (stop, cancelled) = oneshot::channel();
        self.starting.insert(key, stop);
        (LspSession { language: key.0, slot: key.1, token }, cancelled)
    }

    fn launch_at(
        &mut self,
        key: ServerKey,
        container: Option<crate::containers::language::Launch>,
    ) {
        let (lang, _) = key;
        // Both the primary server and every negotiated fallback pass here.
        // Docker uses a separate review of its exact target and command.
        if self.sessions.contains_key(&key)
            || (container.is_none() && (!self.local_trusted || !self.local_slot_available(key)))
        {
            return;
        }
        let Some(spec) = default_server_for_language(lang) else {
            return;
        };
        if container.is_none() && find_in_path(spec.command).is_none() {
            return;
        }
        let Some((root_uri, folders)) = self.launch_folders(key) else { return };
        let (session, mut cancelled) = self.begin_launch(key);
        let tx = self.tx.clone();
        let repaint = Arc::clone(&self.repaint_cb);
        let server_name =
            container.as_ref().map_or_else(|| spec.display_name.to_owned(), |plan| plan.label());

        let _ = tx.send(AsyncMessage::LspStateChanged {
            session: session.clone(),
            state: LspServerState::Starting,
        });
        self.runtime.spawn(async move {
            let send = |message| {
                if tx.send(message).is_ok() {
                    if let Some(cb) = repaint.get() {
                        cb();
                    }
                }
            };
            let failed = |error| {
                if session.token.strong_count() == 0 {
                    return;
                }
                send(AsyncMessage::LspStateChanged {
                    session: session.clone(),
                    state: LspServerState::Failed { error },
                });
            };
            if session.token.strong_count() == 0 {
                return;
            }
            let launched = if let Some(plan) = &container {
                tokio::select! {
                    biased;
                    _ = &mut cancelled => return,
                    launched = plan.spawn(&session.token) => launched,
                }
            } else {
                LspClient::spawn_for_language(lang, &root_uri).map(|mut client| {
                    if lang == LanguageId::Rust && spec.command == "rust-analyzer" {
                        client.enable_rust_reference_lenses(lang);
                    }
                    client
                }).map_err(|e| e.to_string())
            };
            let client = match launched {
                Ok(client) => Arc::new(client),
                Err(err) => return failed(err),
            };
            let stop = async {
                let _ = cancelled.await;
            };
            if let Err(err) = client.initialize_cancellable(&folders, stop).await {
                return failed(if container.is_some() {
                    format!("Could not initialize {server_name}. Check that {} is installed in the container and supports stdio. {err}", spec.command)
                } else {
                    err.to_string()
                });
            }
            if session.token.strong_count() == 0 {
                let _ = client.shutdown().await;
                return;
            }
            let mut diagnostics = client.diagnostics_receiver();
            let mut refresh = client.semantic_refresh_receiver();
            let mut inlay_refresh = client.inlay_refresh_receiver();
            let mut work = client.background_work_receiver();
            send(AsyncMessage::LspClientReady { session: session.clone(), server_name, client });
            loop {
                tokio::select! {
                    changed = diagnostics.changed() => {
                        if changed.is_err() { break; }
                    }
                    changed = refresh.changed() => {
                        if changed.is_err() { break; }
                        if session.token.strong_count() == 0 { return; }
                        if let Some(cb) = repaint.get() { cb(); }
                        continue;
                    }
                    changed = work.changed() => {
                        if changed.is_err() { break; }
                        if session.token.strong_count() == 0 { return; }
                        if let Some(cb) = repaint.get() { cb(); }
                        continue;
                    }
                    changed = inlay_refresh.changed() => {
                        if changed.is_err() { break; }
                        if session.token.strong_count() == 0 { return; }
                        if let Some(cb) = repaint.get() { cb(); }
                        continue;
                    }
                }
                if session.token.strong_count() == 0 {
                    return;
                }
                let snapshot = diagnostics.borrow_and_update().clone();
                let updates: Vec<_> = snapshot
                    .into_iter()
                    .filter_map(|(uri, diags)| {
                        let path = file_uri_to_path(&uri)?;
                        #[cfg(windows)]
                        let path = path.canonicalize().unwrap_or(path);
                        Some((path, diags))
                    })
                    .collect();
                if !updates.is_empty() {
                    send(AsyncMessage::LspDiagnosticsBatch { session: session.clone(), updates });
                }
            }
            // Only the stdout reader owns the diagnostics sender. EOF on a
            // live session means the server stopped; allow a fresh launch.
            if session.token.strong_count() > 0 {
                failed("Language server disconnected".to_owned());
            }
        });
    }

    /// Sends `textDocument/didOpen` asynchronously if a server is running for `lang`.
    pub fn did_open(&mut self, path: &Path, lang: LanguageId, version: i32, text: String) {
        self.did_open_lazy(path, lang, version, || text);
    }

    /// A full didOpen already includes edits made before the server was ready,
    /// Save As, or a language switch. Never replay them as incremental changes.
    pub(crate) fn open_document(&mut self, doc: &mut EditorDocument) {
        let Some(path) = doc.path.clone() else { return };
        let version = i32::try_from(doc.version).unwrap_or(i32::MAX);
        self.did_open_lazy(&path, doc.language, version, || {
            doc.take_journal();
            doc.buffer.text()
        });
    }

    pub(crate) fn did_open_lazy(
        &mut self,
        path: &Path,
        lang: LanguageId,
        version: i32,
        content: impl FnOnce() -> String,
    ) {
        self.semantic.remove_path(path);
        self.inlay.remove_path(path);
        if !self.in_workspace(path) {
            self.documents.remove(path);
            return;
        }
        self.documents.insert(path.to_owned(), lang);
        self.ensure_secondary(path, lang);
        let Some(client) = self.document_client(path, lang) else {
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
        let Some(client) = self.document_client(path, lang) else {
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
        let Some(client) = self.document_client(path, lang) else {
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
        let Some(client) = self.document_client(path, lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        let _ = self.document_tx.send(DocumentNotification::Save { client, uri });
    }

    /// Sends `textDocument/didClose` asynchronously if a server is running.
    pub fn did_close(&mut self, path: &Path, lang: LanguageId) {
        if !self.tracks(path, lang) {
            return;
        }
        self.documents.remove(path);
        self.semantic.remove_path(path);
        self.inlay.remove_path(path);
        let Some(client) =
            self.client_for(path, lang).filter(|client| client.accepts_document(path))
        else {
            return;
        };
        let uri = path_to_file_uri(path);
        let _ = self.document_tx.send(DocumentNotification::Close { client, uri });
    }

    // Queue this barrier before spawning so a request observes the didOpen or
    // latest didChange sent earlier in the same UI frame.
    pub(crate) fn after_notifications(
        &self,
        request: impl std::future::Future<Output = Option<AsyncMessage>> + Send + 'static,
    ) {
        let (ready, synced) = tokio::sync::oneshot::channel();
        let _ = self.document_tx.send(DocumentNotification::Flush(ready));
        let tx = self.tx.clone();
        let repaint = Arc::clone(&self.repaint_cb);
        self.runtime.spawn(async move {
            // The notification worker only stops at runtime shutdown.
            if synced.await.is_err() {
                return;
            }
            if let Some(message) = request.await {
                if tx.send(message).is_ok() {
                    if let Some(cb) = repaint.get() {
                        cb();
                    }
                }
            }
        });
    }

    /// Requests hover text at `pos` for `path`.
    pub fn request_hover(&self, path: &Path, lang: LanguageId, pos: Position) {
        let (Some(client), Some(session)) =
            (self.document_client(path, lang), self.document_session(path, lang))
        else {
            return;
        };
        let uri = path_to_file_uri(path);
        let path_owned = path.to_path_buf();
        self.after_notifications(async move {
            let hover = client.hover(&uri, pos).await.ok()??;
            let text = extract_hover_text(&hover);
            (!text.trim().is_empty()).then_some(AsyncMessage::LspHoverReady {
                session,
                path: path_owned,
                pos,
                text,
            })
        });
    }

    /// Requests completions at `pos` for `path`.
    pub fn request_completion(
        &self,
        path: &Path,
        lang: LanguageId,
        pos: Position,
        typed: String,
        version: u64,
    ) {
        let (Some(client), Some(session)) =
            (self.document_client(path, lang), self.document_session(path, lang))
        else {
            return;
        };
        let uri = path_to_file_uri(path);
        let path_owned = path.to_path_buf();
        self.after_notifications(async move {
            let mut items = client.completion(&uri, pos).await.ok()?;
            completion::rank(&mut items, &typed);
            (!items.is_empty()).then_some(AsyncMessage::LspCompletionReady {
                session,
                pos,
                version,
                path: path_owned,
                items,
            })
        });
    }

    /// All three navigation methods share the same ordered document stream.
    pub(crate) fn request_goto_definition(
        &self,
        path: &Path,
        lang: LanguageId,
        pos: Position,
        kind: vsr_lsp::client::Navigation,
    ) -> Option<(u64, LspSession)> {
        let client = self.document_client(path, lang)?;
        let session = self.document_session(path, lang)?;
        if client.status() != vsr_lsp::LspStatus::Ready {
            return None;
        }
        let request_id = self.allocate_request_id();
        let uri = path_to_file_uri(path);
        let path = path.to_owned();
        let launch = session.clone();
        self.after_notifications(async move {
            if launch.token.strong_count() == 0 {
                return None;
            }
            let result = client.goto_target(kind, &uri, pos).await.map_err(|e| e.to_string());
            Some(AsyncMessage::LspGotoDefReady { session: launch, request_id, path, result })
        });
        Some((request_id, session))
    }

    pub(crate) fn definition_current(&self, session: &LspSession, path: &Path) -> bool {
        self.document_session(path, session.language)
            .is_some_and(|s| s.token.ptr_eq(&session.token))
            && self
                .document_client(path, session.language)
                .is_some_and(|c| c.status() == vsr_lsp::LspStatus::Ready)
    }

    /// Requests document formatting via LSP and returns edits asynchronously.
    pub fn request_formatting(
        &self,
        path: &Path,
        lang: LanguageId,
        document_id: vsr_core::DocumentId,
        document_version: u64,
        tab_size: u32,
        insert_spaces: bool,
    ) {
        let (Some(client), Some(session)) =
            (self.document_client(path, lang), self.document_session(path, lang))
        else {
            return;
        };
        let uri = path_to_file_uri(path);
        let path_owned = path.to_path_buf();
        self.after_notifications(async move {
            let edits = client.formatting(&uri, tab_size, insert_spaces).await.ok()?;
            Some(AsyncMessage::LspFormattingReady {
                session,
                document_id,
                document_version,
                path: path_owned,
                edits,
            })
        });
    }

    fn allocate_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn symbol_source(
        &self,
        state: &VsrAppState,
        path: &Path,
        lang: LanguageId,
    ) -> Option<LspSession> {
        if !self.local_trusted
            || !trust::current(state, self.review_generation)
            || state.remote.is_mounted()
            || self.active_container_language() == Some(lang)
        {
            return None;
        }
        let client = self.document_client(path, lang)?;
        if !client.supports_workspace_symbols()
            || client.status() != vsr_lsp::LspStatus::Ready
            || client.sync_kind() == TextDocumentSyncKind::None
        {
            return None;
        }
        self.document_session(path, lang)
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
        let Some(client) = self.document_client(path, lang) else {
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
        self.after_notifications(async move {
            let result = client.signature_help(&uri, pos).await.map_err(|err| err.to_string());
            Some(AsyncMessage::LspSignatureHelpReady {
                request_id,
                path: path_owned,
                document_version,
                result,
            })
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
        let Some(client) = self.document_client(path, lang) else {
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
        self.after_notifications(async move {
            let result = client
                .references(&uri, pos, include_declaration)
                .await
                .map_err(|err| err.to_string());
            Some(AsyncMessage::LspReferencesReady {
                request_id,
                path: path_owned,
                document_version,
                result,
            })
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
        let Some(client) = self.document_client(path, lang) else {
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
        self.after_notifications(async move {
            let result = client.rename(&uri, pos, &new_name).await.map_err(|err| err.to_string());
            Some(AsyncMessage::LspRenameReady {
                request_id,
                path: path_owned,
                document_version,
                new_name,
                result,
            })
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
        let Some(client) = self.document_client(path, lang) else {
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
        self.after_notifications(async move {
            let result =
                client.code_action(&uri, range, &diagnostics).await.map_err(|err| err.to_string());
            Some(AsyncMessage::LspCodeActionReady {
                request_id,
                path: path_owned,
                document_version,
                result,
            })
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
        let Some(client) = self.document_client(path, lang) else {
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
        self.after_notifications(async move {
            let result = client.document_symbol(&uri).await.map_err(|err| err.to_string());
            Some(AsyncMessage::LspDocumentSymbolReady {
                request_id,
                path: path_owned,
                document_version,
                result,
            })
        });
        request_id
    }

    /// Gracefully shuts down all active language servers on exit or workspace switch.
    pub fn shutdown_all(&mut self) {
        self.sessions.clear();
        self.starting.clear();
        self.routes.clear_sessions();
        self.documents.clear();
        self.semantic = semantic::Cache::default();
        self.inlay.clear();
        self.diagnostic_owners.clear();
        for (_, client) in std::mem::take(&mut self.clients) {
            self.stop_client(client);
        }
    }
}

impl VsrAppState {
    fn clear_lsp_interactions(&mut self) {
        self.lens_picker = None;
        self.workspace_symbols = None;
        self.definition_picker = None;
        self.pending_lsp_requests.clear();
        self.signature_help = None;
        self.rename_picker = None;
        self.references_picker = None;
        self.code_action_picker = None;
        self.document_symbol_picker = None;
        self.hover_popup = None;
        self.completion_popup = Default::default();
    }

    pub(crate) fn reset_lsp_folders(&mut self) {
        if !self.lsp_host.set_folders(&self.folders) {
            return;
        }
        self.clear_lsp_interactions();
        for state in self.lsp_states.values_mut() {
            if !matches!(state, LspServerState::Unavailable { .. }) {
                *state = LspServerState::Stopped;
            }
        }
        self.clear_server_diagnostics(None);
        // Tabs remain open across a folder switch. Only replay documents
        // belonging to the new workspace, including its secondary roots.
        for tab in &self.tabs {
            let TabContent::Editor(doc) = &tab.content else { continue };
            let Some(path) = &doc.path else { continue };
            if self.folders.iter().any(|(root, _)| path.starts_with(root)) {
                self.lsp_host.documents.insert(path.clone(), doc.language);
                self.lsp_host.ensure_started(doc.language);
            }
        }
    }

    pub(crate) fn lsp_server_failed(&mut self, lang: LanguageId) {
        self.lens_picker.take_if(|p| p.session.language == lang);
        self.workspace_symbols.take_if(|p| p.session.language == lang);
        self.definition_picker.take_if(|p| p.session.language == lang);
        self.lsp_host.semantic.remove_language(lang);
        self.lsp_host.inlay.remove_language(lang);
        self.lsp_host.sessions.retain(|(language, _), _| *language != lang);
        self.lsp_host.starting.retain(|(language, _), _| *language != lang);
        self.pending_lsp_requests.retain(|_, request| !self.lsp_host.tracks(&request.path, lang));
        self.lsp_host.routes.forget_language(lang);
        let keys: Vec<_> =
            self.lsp_host.clients.keys().copied().filter(|key| key.0 == lang).collect();
        for key in keys {
            if let Some(client) = self.lsp_host.clients.remove(&key) {
                self.lsp_host.stop_client(client);
            }
        }
        self.clear_server_diagnostics(Some((lang, None)));
    }

    fn clear_server_diagnostics(&mut self, scope: Option<(LanguageId, Option<usize>)>) {
        let affected = |path: &Path| {
            scope.is_none_or(|(lang, slot)| {
                self.lsp_host.diagnostic_owners.get(path).is_some_and(|owner| {
                    owner.0 == lang && slot.is_none_or(|index| index == owner.1)
                })
            })
        };
        self.workspace_diagnostics.retain(|path, diagnostics| {
            if affected(path) {
                *diagnostics = crate::testing::merge_diagnostics(Some(diagnostics), vec![]);
            }
            !diagnostics.is_empty()
        });
        for tab in &mut self.tabs {
            let TabContent::Editor(doc) = &mut tab.content else { continue };
            let Some(path) = &doc.path else { continue };
            if affected(path) {
                doc.set_diagnostics(
                    self.workspace_diagnostics.get(path).cloned().unwrap_or_default(),
                );
            }
        }
        if let Some((lang, slot)) = scope {
            self.lsp_host
                .diagnostic_owners
                .retain(|_, owner| owner.0 != lang || slot.is_some_and(|index| index != owner.1));
        }
    }
}

fn no_running_server_message() -> String {
    "No running LSP server for this language. Check Manage Language Server Trust in the Command Palette.".to_owned()
}

/// Converts an editor (Unicode scalar) position to the UTF-16 position expected
/// by `vsr_lsp::LspClient`. The returned [`Position`] is a wire-position carrier;
/// its `character` field is a UTF-16 code-unit column, not a scalar column.
pub fn position_to_lsp(buffer: &TextBuffer, pos: Position) -> Option<Position> {
    if pos.line >= buffer.len_lines() || pos.character > buffer.line_len_chars(pos.line) {
        return None;
    }
    buffer.char_to_lsp(buffer.line_to_char(pos.line) + pos.character)
}

/// Converts a UTF-16 wire position back to an editor position. Invalid lines,
/// out-of-range columns, and columns splitting a surrogate pair are rejected.
pub fn position_from_lsp(buffer: &TextBuffer, pos: Position) -> Option<Position> {
    Some(buffer.char_to_pos(buffer.lsp_to_char(pos)?))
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
    let (authority, path) = rest.split_once('/')?;
    if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
        return None;
    }
    // Check separators after decoding, before any filesystem operation. The
    // only accepted extended prefix is the one followed by a local drive.
    let decoded = percent_decode(path)?;
    if decoded.contains('\0') {
        return None;
    }
    let drive = decoded.strip_prefix("/?/").unwrap_or(&decoded);
    if let [letter, b':', tail @ ..] = drive.as_bytes() {
        if letter.is_ascii_alphabetic() {
            return tail.starts_with(b"/").then(|| PathBuf::from(drive));
        }
    }
    if decoded.starts_with(['/', '\\']) {
        return None;
    }
    Some(PathBuf::from(format!("/{decoded}")))
}

fn percent_decode(input: &str) -> Option<String> {
    let mut bytes = input.bytes();
    let mut out = Vec::with_capacity(input.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            out.push((hex_val(bytes.next()?)? << 4) | hex_val(bytes.next()?)?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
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
    fn failed_startup_does_not_retry_or_cancel_a_replacement_or_sibling() {
        use tokio::sync::oneshot::error::TryRecvError::{Closed, Empty};
        let (_temp, mut state, _, _) = sessions::workspace();
        let lang = LanguageId::Cpp;
        let (first, mut failed) = state.lsp_host.begin_launch((lang, 0));
        let (_, mut sibling) = state.lsp_host.begin_launch((lang, 1));
        let (_, mut independent) = state.lsp_host.begin_launch((LanguageId::Rust, 0));
        let timeout = || AsyncMessage::LspStateChanged {
            session: first.clone(),
            state: LspServerState::Failed { error: "initialize timed out".into() },
        };
        state.async_tx.send(timeout()).unwrap();
        state.drain_async_messages();
        assert!(matches!(failed.try_recv(), Err(Closed)));
        assert!(state.lsp_host.session(lang).is_none());
        assert!(matches!(state.lsp_states.get(&lang), Some(LspServerState::Failed { .. })));
        assert!(matches!(sibling.try_recv(), Err(Empty)));

        let (next, mut replacement) = state.lsp_host.begin_launch((lang, 0));
        state.async_tx.send(timeout()).unwrap();
        state.drain_async_messages();
        assert!(matches!(replacement.try_recv(), Err(Empty)));
        assert!(next.token.upgrade().is_some());
        state.lsp_server_failed(lang);
        assert!(matches!(replacement.try_recv(), Err(Closed)));
        assert!(matches!(sibling.try_recv(), Err(Closed)));
        assert!(matches!(independent.try_recv(), Err(Empty)));
        state.lsp_host.shutdown_all();
        assert!(matches!(independent.try_recv(), Err(Closed)));
        assert!(state.lsp_host.starting.is_empty());
    }

    #[test]
    fn opening_and_reloading_without_a_server_never_materializes_full_text() {
        let runtime =
            Arc::new(tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap());
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut host = LspHost::new(runtime, tx);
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
    fn rejects_nonlocal_and_invalid_file_uris() {
        for uri in [
            "file://server/share/file.rs",
            "file:////server/share/file.rs",
            "file://localhost//server/share/file.rs",
            "file:///%2Fserver/share/file.rs",
            "file:///%5Cserver/share/file.rs",
            "file:///tmp/%00file.rs",
            "file:///tmp/%FF",
            "file:///tmp/%",
            "file:///C:relative",
        ] {
            assert_eq!(file_uri_to_path(uri), None, "{uri}");
        }
    }

    #[test]
    fn localhost_file_uris_use_local_paths() {
        assert_eq!(file_uri_to_path("file://LOCALHOST/tmp/a"), Some(PathBuf::from("/tmp/a")));
        assert_eq!(file_uri_to_path("file://localhost/C%3A/a"), Some(PathBuf::from("C:/a")));
    }

    #[test]
    fn extended_windows_drive_path_uri_round_trip() {
        let uri = path_to_file_uri(Path::new(r"\\?\C:\Users\Test\my file.rs"));
        assert_eq!(uri, "file:///C:/Users/Test/my%20file.rs");
        let path = file_uri_to_path(&uri).expect("decode uri");
        assert_eq!(path, PathBuf::from("C:/Users/Test/my file.rs"));
    }

    #[test]
    fn extended_windows_unc_path_is_not_local() {
        let uri = path_to_file_uri(Path::new(r"\\?\UNC\server\share\my file.rs"));
        assert_eq!(uri, "file:////server/share/my%20file.rs");
        assert!(file_uri_to_path(&uri).is_none());
    }

    #[test]
    fn uri_with_extended_prefix_decodes_to_standard_path() {
        let path = file_uri_to_path("file:////?/C:/Users/Test/my%20file.rs").expect("decode uri");
        assert_eq!(path, PathBuf::from("C:/Users/Test/my file.rs"));
        assert!(file_uri_to_path("file:////?/UNC/server/share/my%20file.rs").is_none());
    }

    #[test]
    fn wire_line_breaks_keep_workspace_edits_on_their_requested_text() {
        for separator in ['\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'] {
            let input = format!("a{separator}b\nx\r😀{separator}z\r\nlast");
            let edit = |line, from, to, new| {
                TextEdit::new(Range::new(Position::new(line, from), Position::new(line, to)), new)
            };
            let edits = vec![edit(1, 0, 1, "Y"), edit(2, 3, 4, "Z"), edit(0, 2, 3, "B")];
            assert_eq!(
                apply_text_edits(&input, edits),
                format!("a{separator}B\nY\r😀{separator}Z\r\nlast")
            );
            let e = edit(1, 0, 1, "Y");
            assert_eq!(apply_text_edits(&input, vec![e.clone(), edit(2, 1, 2, "bad")]), input);
            assert_eq!(apply_text_edits(&input, vec![e, edit(4, 0, 1, "bad")]), input);
            let buffer = TextBuffer::from_text(&input);
            for (wire, editor) in [
                ((0, 2), (1, 0)),
                ((1, 0), (2, 0)),
                ((2, 2), (3, 1)),
                ((2, 3), (4, 0)),
                ((3, 2), (5, 2)),
            ] {
                let wire = Position::new(wire.0, wire.1);
                let editor = Position::new(editor.0, editor.1);
                assert_eq!(position_from_lsp(&buffer, wire), Some(editor));
                assert_eq!(position_to_lsp(&buffer, editor), Some(wire));
            }
        }
    }

    #[test]
    fn wire_line_breaks_do_not_change_breakpoint_rows_or_target_nearby_text() {
        use vsr_core::DocumentId;
        use vsr_editor::{Cursor, EditGroup, EditOp};
        let mut doc = EditorDocument::from_text(
            DocumentId::new(1),
            None,
            LanguageId::Rust,
            "x\u{2028}b\na\nz",
        );
        doc.toggle_breakpoint(3);
        doc.apply_ops(
            vec![EditOp::new(2, "b\na\n", "replaced\n")],
            vec![Cursor::collapsed(2)],
            EditGroup::Command,
        );
        let entries = doc.take_journal();
        assert_eq!(entries[0].start_pos_utf16, Position::new(0, 2));
        assert_eq!(entries[0].end_pos_utf16, Position::new(2, 0));
        assert!(doc.breakpoints.contains(&2));
        assert!(doc.undo());
        assert!(doc.breakpoints.contains(&3));
        assert_eq!(doc.buffer.text(), "x\u{2028}b\na\nz");
        assert!(doc.redo());
        assert!(doc.breakpoints.contains(&2));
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
