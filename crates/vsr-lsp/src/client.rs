use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch, Mutex};
use tokio::task::JoinHandle;
use tracing::Instrument;
use vsr_core::{Diagnostic, LanguageId, Position, Range, TextEdit};

use crate::codec::{LspFrameReader, LspFrameWriter};
use crate::error::{DiagnosticsMap, LspError};
use crate::servers::{default_server_for_language, find_in_path};
use crate::types::{
    core_diagnostic_to_lsp_json, lsp_diagnostic_to_core, parse_lsp_text_edits, LspCodeAction,
    LspCompletionItem, LspDocumentSymbol, LspHover, LspLocation, LspPosition, LspRange,
    LspSignatureHelp, LspStatus, LspWorkspaceEdit, PublishDiagnosticsParams, ShutdownOutcome,
    TextDocumentSyncKind,
};

pub mod inlay;
pub mod lens;
mod navigation;
mod rpc;
pub mod semantic;
mod startup;
pub mod symbols;
pub mod workspace;
pub use navigation::Navigation;
use workspace::WorkspaceMap;

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_DEFINITIONS: usize = 32;
const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
const DEFAULT_KILL_WAIT: Duration = Duration::from_secs(2);
const WRITER_QUEUE_DEPTH: usize = 64;

enum WriterCmd {
    Frame(Vec<u8>),
    /// Explicitly drops the taken `ChildStdin` handle so EOF is delivered to the server process.
    CloseStdin(oneshot::Sender<()>),
}

struct Pending {
    tx: oneshot::Sender<Result<Value, LspError>>,
    max_bytes: usize,
}

type PendingMap = Arc<Mutex<HashMap<i64, Pending>>>;

struct Refresh {
    semantic: watch::Sender<u64>,
    inlay: watch::Sender<u64>,
    providers: Arc<OnceLock<inlay::Providers>>,
    busy: watch::Sender<bool>,
}

impl Refresh {
    // rust-analyzer may return an empty first result while loading the
    // project. A busy -> idle transition is a reason to check again even
    // if the server doesn't issue an explicit inlayHint/refresh request.
    fn server_status(&self, params: Option<&serde_json::value::RawValue>) {
        #[derive(serde::Deserialize)]
        struct Status<'a> {
            health: &'a str,
            quiescent: bool,
        }
        let Some(raw) = params.map(|v| v.get()).filter(|v| v.len() <= 32768 && v.starts_with('{'))
        else {
            return;
        };
        let Ok(status) = serde_json::from_str::<Status<'_>>(raw) else { return };
        if !matches!(status.health, "ok" | "warning" | "error") {
            return;
        }
        let working = !status.quiescent;
        let changed = self.busy.send_if_modified(|busy| {
            if *busy == working {
                return false;
            }
            *busy = working;
            true
        });
        if changed && status.quiescent && status.health != "error" {
            self.inlay.send_modify(|revision| *revision = revision.wrapping_add(1));
        }
    }
}

const STATUS_STARTING: u8 = 0;
const STATUS_READY: u8 = 1;
const STATUS_SHUTTING_DOWN: u8 = 2;
const STATUS_STOPPED: u8 = 3;
const STATUS_FAILED: u8 = 4;

fn encode_status(status: LspStatus) -> u8 {
    match status {
        LspStatus::Starting => STATUS_STARTING,
        LspStatus::Ready => STATUS_READY,
        LspStatus::ShuttingDown => STATUS_SHUTTING_DOWN,
        LspStatus::Stopped => STATUS_STOPPED,
        LspStatus::Failed => STATUS_FAILED,
    }
}

fn decode_status(raw: u8) -> LspStatus {
    match raw {
        STATUS_READY => LspStatus::Ready,
        STATUS_SHUTTING_DOWN => LspStatus::ShuttingDown,
        STATUS_STOPPED => LspStatus::Stopped,
        STATUS_FAILED => LspStatus::Failed,
        _ => LspStatus::Starting,
    }
}

/// Async JSON-RPC 2.0 LSP client over child process stdio.
///
/// Guarantees:
/// - Cancellation-safe `Content-Length` framing (`LspFrameReader` / `LspFrameWriter`).
/// - Explicit `ChildStdin` drop before waiting for EOF-driven exit.
/// - Preserved `Child` handle ownership so timed-out shutdown escalates to `start_kill()` +
///   `wait()` reaping.
/// - Async spans applied via `.instrument(...)` — never holding span guards across `.await`.
pub struct LspClient {
    server_cmd: String,
    root_uri: String,
    workspace: Option<Arc<WorkspaceMap>>,
    // Capture the exact wire values after any container URI mapping.
    folder_list: Arc<OnceLock<Value>>,
    folder_support: OnceLock<bool>,
    workspace_symbols: OnceLock<bool>,
    next_id: AtomicI64,
    status: Arc<AtomicU8>,
    sync_kind: AtomicU8,
    signature_triggers: OnceLock<SignatureTriggers>,
    utf16_positions: OnceLock<bool>,
    navigation: OnceLock<navigation::Providers>,
    lens_provider: OnceLock<lens::Provider>,
    rust_reference_lenses: bool,
    semantic_legend: OnceLock<semantic::Legend>,
    semantic_refresh: watch::Receiver<u64>,
    inlay_providers: Arc<OnceLock<inlay::Providers>>,
    inlay_refresh: watch::Receiver<u64>,
    background_work: watch::Receiver<bool>,
    writer_tx: Mutex<Option<mpsc::Sender<WriterCmd>>>,
    pending: PendingMap,
    diagnostics_rx: watch::Receiver<DiagnosticsMap>,
    child: Mutex<Option<Child>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

#[derive(Default)]
struct SignatureTriggers {
    initial: Vec<char>,
    retrigger: Vec<char>,
}

impl SignatureTriggers {
    fn from_initialize_result(caps: &Value) -> Self {
        let provider = &caps["capabilities"]["signatureHelpProvider"];
        let chars = |field: &str| {
            provider[field]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| {
                    let mut chars = s.as_str()?.chars();
                    let first = chars.next()?;
                    chars.next().is_none().then_some(first)
                })
                .collect()
        };
        Self { initial: chars("triggerCharacters"), retrigger: chars("retriggerCharacters") }
    }
}

impl LspClient {
    /// Spawns a language server subprocess using stdio JSON-RPC 2.0 transport.
    pub fn spawn(
        server_cmd: impl Into<String>,
        args: &[&str],
        root_uri: impl Into<String>,
    ) -> Result<Self, LspError> {
        let server_cmd = server_cmd.into();
        let mut command = Command::new(&server_cmd);
        command.args(args);
        Self::spawn_command(server_cmd, command, root_uri.into(), None)
    }

    /// Attach the same framed stdio client to an explicitly approved transport.
    /// Never resolve the server name or its arguments on the local PATH here.
    pub fn spawn_mapped(
        server_name: String,
        command: Command,
        workspace: WorkspaceMap,
    ) -> Result<Self, LspError> {
        let root_uri = path_to_file_uri(workspace.local_root());
        Self::spawn_command(server_name, command, root_uri, Some(Arc::new(workspace)))
    }

    /// Cheap lexical preflight before a document is flattened. The protocol
    /// boundary also checks the canonical path on the background worker.
    #[must_use]
    pub fn accepts_document(&self, path: &Path) -> bool {
        self.workspace.as_ref().is_none_or(|workspace| workspace.contains(path))
    }

    fn spawn_command(
        server_cmd: String,
        mut command: Command,
        root_uri: String,
        workspace: Option<Arc<WorkspaceMap>>,
    ) -> Result<Self, LspError> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = command
            .spawn()
            .map_err(|e| LspError::Spawn { command: server_cmd.clone(), reason: e.to_string() })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| LspError::Protocol("failed to capture child stdin pipe".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| LspError::Protocol("failed to capture child stdout pipe".into()))?;
        let stderr = child.stderr.take();

        let status = Arc::new(AtomicU8::new(STATUS_STARTING));
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (diagnostics_tx, diagnostics_rx) = watch::channel(DiagnosticsMap::new());
        let (semantic, semantic_refresh) = watch::channel(0);
        let (inlay, inlay_refresh) = watch::channel(0);
        let inlay_providers = Arc::new(OnceLock::new());
        let (busy, background_work) = watch::channel(false);
        let refresh_tx = Refresh { semantic, inlay, providers: Arc::clone(&inlay_providers), busy };
        let (writer_tx, mut writer_rx) = mpsc::channel::<WriterCmd>(WRITER_QUEUE_DEPTH);

        let (replies, mut reply_rx) = mpsc::channel::<Vec<u8>>(WRITER_QUEUE_DEPTH);

        let writer_span = tracing::debug_span!("lsp_writer", server = %server_cmd);
        let writer_task = tokio::spawn(
            async move {
                let mut stdin_opt = Some(stdin);
                let mut frame_writer = LspFrameWriter::new();
                let mut replies_open = true;
                loop {
                    let cmd = tokio::select! {
                        biased;
                        reply = reply_rx.recv(), if replies_open => {
                            let Some(payload) = reply else {
                                replies_open = false;
                                continue;
                            };
                            WriterCmd::Frame(payload)
                        }
                        cmd = writer_rx.recv() => {
                            let Some(cmd) = cmd else { break };
                            cmd
                        }
                    };
                    match cmd {
                        WriterCmd::Frame(payload) => {
                            let Some(pipe) = stdin_opt.as_mut() else {
                                tracing::debug!("Ignoring LSP frame after stdin closed");
                                break;
                            };
                            if let Err(err) = frame_writer.write_frame(pipe, &payload).await {
                                tracing::debug!(error = %err, "LSP stdin write failed");
                                break;
                            }
                        }
                        WriterCmd::CloseStdin(ack) => {
                            // Explicitly drop taken ChildStdin to deliver EOF to the server.
                            drop(stdin_opt.take());
                            let _ = ack.send(());
                            break;
                        }
                    }
                }
                // Ensure the taken write pipe is dropped on any exit path.
                drop(stdin_opt);
            }
            .instrument(writer_span),
        );

        let reader_pending = Arc::clone(&pending);
        let reader_status = Arc::clone(&status);
        let reader_workspace = workspace.clone();
        let folder_list = Arc::new(OnceLock::new());
        let reader_folders = Arc::clone(&folder_list);
        let reader_span = tracing::debug_span!("lsp_reader", server = %server_cmd);
        let reader_task = tokio::spawn(
            async move {
                let mut stdout = stdout;
                let mut frame_reader = LspFrameReader::default();
                loop {
                    match frame_reader.read_frame(&mut stdout).await {
                        Ok(Some(payload)) => {
                            if let Err(err) = handle_incoming_message(
                                &payload,
                                &reader_pending,
                                &diagnostics_tx,
                                &refresh_tx,
                                &replies,
                                reader_workspace.as_deref(),
                                reader_folders.get(),
                            )
                            .await
                            {
                                tracing::debug!(error = %err, "LSP reply queue stopped");
                                break;
                            }
                        }
                        Ok(None) => {
                            tracing::debug!("LSP stdout closed cleanly");
                            break;
                        }
                        Err(err) => {
                            tracing::debug!(error = %err, "LSP stdout reader stopped");
                            break;
                        }
                    }
                }
                if reader_status.load(Ordering::Acquire) != STATUS_SHUTTING_DOWN {
                    reader_status.store(STATUS_STOPPED, Ordering::Release);
                }
                fail_all_pending(&reader_pending).await;
            }
            .instrument(reader_span),
        );

        let mut tasks = vec![writer_task, reader_task];
        if let Some(err_pipe) = stderr {
            let stderr_span = tracing::debug_span!("lsp_stderr", server = %server_cmd);
            let stderr_task = tokio::spawn(
                async move {
                    let mut lines = BufReader::new(err_pipe).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        tracing::trace!(line = %line, "LSP stderr");
                    }
                }
                .instrument(stderr_span),
            );
            tasks.push(stderr_task);
        }

        tracing::info!(server = %server_cmd, root_uri = %root_uri, "Spawned LSP server");

        Ok(Self {
            server_cmd,
            root_uri,
            workspace,
            folder_list,
            folder_support: OnceLock::new(),
            workspace_symbols: OnceLock::new(),
            next_id: AtomicI64::new(1),
            status,
            sync_kind: AtomicU8::new(TextDocumentSyncKind::Full as u8),
            signature_triggers: OnceLock::new(),
            utf16_positions: OnceLock::new(),
            navigation: OnceLock::new(),
            lens_provider: OnceLock::new(),
            rust_reference_lenses: false,
            semantic_legend: OnceLock::new(),
            semantic_refresh,
            inlay_providers,
            inlay_refresh,
            background_work,
            writer_tx: Mutex::new(Some(writer_tx)),
            pending,
            diagnostics_rx,
            child: Mutex::new(Some(child)),
            tasks: Mutex::new(tasks),
        })
    }

    /// Resolves and spawns the default language server for `language` if available on `PATH`.
    pub fn spawn_for_language(
        language: LanguageId,
        root_uri: impl Into<String>,
    ) -> Result<Self, LspError> {
        let spec = default_server_for_language(language)
            .ok_or_else(|| LspError::ServerUnavailable(language.display_name().to_string()))?;
        let exe = find_in_path(spec.command)
            .ok_or_else(|| LspError::ServerUnavailable(spec.command.to_string()))?;
        let mut command = Command::new(&exe);
        command.args(spec.args);
        Self::spawn_command(exe.to_string_lossy().into_owned(), command, root_uri.into(), None)
    }

    /// Returns the server command name or executable path.
    #[must_use]
    pub fn server_cmd(&self) -> &str {
        &self.server_cmd
    }

    /// Returns the current connection status.
    #[must_use]
    pub fn status(&self) -> LspStatus {
        decode_status(self.status.load(Ordering::Acquire))
    }

    /// Background work reported by the server, independent of transport readiness.
    #[must_use]
    pub fn background_work_receiver(&self) -> watch::Receiver<bool> {
        self.background_work.clone()
    }

    #[must_use]
    pub fn has_background_work(&self) -> bool {
        self.status() == LspStatus::Ready && *self.background_work.borrow()
    }

    /// True only when the initialized server explicitly supports multiple roots.
    #[must_use]
    pub fn supports_workspace_folders(&self) -> bool {
        self.folder_support.get() == Some(&true)
    }

    /// Returns the document sync kind advertised by the server during `initialize`.
    #[must_use]
    pub fn sync_kind(&self) -> TextDocumentSyncKind {
        match self.sync_kind.load(Ordering::Acquire) {
            0 => TextDocumentSyncKind::None,
            2 => TextDocumentSyncKind::Incremental,
            _ => TextDocumentSyncKind::Full,
        }
    }

    /// Honor the server's trigger set. Retriggers only apply during an open hint.
    #[must_use]
    pub fn triggers_signature_help(&self, typed: char, active: bool) -> bool {
        self.signature_triggers
            .get()
            .is_some_and(|t| t.initial.contains(&typed) || (active && t.retrigger.contains(&typed)))
    }

    /// Returns a cloned watch receiver yielding updated diagnostics maps keyed by URI.
    #[must_use]
    pub fn diagnostics_receiver(&self) -> watch::Receiver<DiagnosticsMap> {
        self.diagnostics_rx.clone()
    }

    /// Returns the latest published diagnostics for `uri`.
    #[must_use]
    pub fn diagnostics_for(&self, uri: &str) -> Vec<Diagnostic> {
        self.diagnostics_rx.borrow().get(uri).cloned().unwrap_or_default()
    }

    /// Sends `initialize` followed by `initialized`.
    pub async fn initialize(&self) -> Result<Value, LspError> {
        self.initialize_with_folders(&[]).await
    }

    /// Initialize with the complete list of named workspace folders.
    pub async fn initialize_with_folders(
        &self,
        folders: &[(String, String)],
    ) -> Result<Value, LspError> {
        self.initialize_cancellable(folders, std::future::pending()).await
    }

    async fn handshake(
        &self,
        folders: &[(String, String)],
        timeout: Duration,
    ) -> Result<Value, LspError> {
        let span = tracing::info_span!("lsp_initialize", server = %self.server_cmd);
        let mut params = json!({
            "processId": std::process::id(),
            "rootUri": self.root_uri,
            "capabilities": {
                "experimental": { "serverStatusNotification": true },
                "general": {
                    "positionEncodings": ["utf-16"],
                    "staleRequestSupport": {
                        "cancel": false,
                        "retryOnContentModified": ["textDocument/inlayHint"]
                    }
                },
                "workspace": {
                    "configuration": true,
                    "workspaceFolders": true,
                    "semanticTokens": { "refreshSupport": true },
                    "inlayHint": { "refreshSupport": true }
                },
                "textDocument": {
                    "semanticTokens": semantic::capabilities(),
                    "inlayHint": { "dynamicRegistration": true },
                    "definition": { "linkSupport": true },
                    "implementation": { "dynamicRegistration": false, "linkSupport": true },
                    "typeDefinition": { "dynamicRegistration": false, "linkSupport": true },
                    "synchronization": {
                        "didSave": true,
                        "dynamicRegistration": false
                    },
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "completion": {
                        "completionItem": { "snippetSupport": false, "insertReplaceSupport": true },
                        "insertTextMode": 1
                    },
                    "publishDiagnostics": { "relatedInformation": false }
                }
            }
        });
        // Mapped sessions cannot round-trip opaque codeLens/resolve data.
        if self.workspace.is_none() {
            // Only local sessions can compare a filter with the same URI
            // spelling as didOpen. This does not register filesystem watchers.
            params["capabilities"]["textDocument"]["filters"] =
                json!({"relativePatternSupport": true});
            params["capabilities"]["textDocument"]["codeLens"] =
                json!({"dynamicRegistration": false});
            params["capabilities"]["workspace"]["symbol"] = json!({"dynamicRegistration": false});
            if self.rust_reference_lenses {
                params["capabilities"]["experimental"]["commands"] =
                    json!({"commands":[lens::SHOW_REFERENCES]});
            }
        }
        if !folders.is_empty() {
            params["workspaceFolders"] = Value::Array(
                folders.iter().map(|(uri, name)| json!({"uri":uri,"name":name})).collect(),
            );
        }
        let caps = self.request("initialize", params, timeout).instrument(span).await?;
        let supported = caps
            .pointer("/capabilities/workspace/workspaceFolders/supported")
            .and_then(Value::as_bool)
            == Some(true);
        let _ = self.folder_support.set(supported);
        let detected = TextDocumentSyncKind::from_initialize_result(&caps);
        let _ = self
            .utf16_positions
            .set(caps["capabilities"].get("positionEncoding").is_none_or(|v| v == "utf-16"));
        if self.utf16_positions.get() == Some(&true) {
            let _ = self.navigation.set(navigation::Providers::from_initialize(&caps));
            let _ =
                self.workspace_symbols.set(self.workspace.is_none() && symbols::provider(&caps));
            let _ = self.inlay_providers.set(inlay::Providers::new(&caps));
            if self.workspace.is_none() {
                if let Some(provider) = lens::Provider::from_initialize(&caps) {
                    let _ = self.lens_provider.set(provider);
                }
            }
        }
        if let Some(legend) = semantic::Legend::from_initialize_result(&caps) {
            let _ = self.semantic_legend.set(legend);
        }
        let _ = self.signature_triggers.set(SignatureTriggers::from_initialize_result(&caps));
        self.sync_kind.store(detected as u8, Ordering::Release);
        self.notify("initialized", json!({})).await?;
        self.status.store(encode_status(LspStatus::Ready), Ordering::Release);
        Ok(caps)
    }

    /// Sends `textDocument/didOpen`.
    pub async fn did_open(
        &self,
        uri: &str,
        language_id: LanguageId,
        version: i32,
        text: &str,
    ) -> Result<(), LspError> {
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id.as_str(),
                    "version": version,
                    "text": text
                }
            }),
        )
        .await
    }

    /// Sends `textDocument/didChange` (full-document sync).
    pub async fn did_change(&self, uri: &str, version: i32, text: &str) -> Result<(), LspError> {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": text }]
            }),
        )
        .await
    }

    /// Sends `textDocument/didChange` with incremental ranged edits.
    ///
    /// Note: `TextEdit` uses Unicode scalar `Position`. For correct UTF-16
    /// positions as required by the LSP spec, use [`did_change_incremental_utf16`].
    pub async fn did_change_incremental(
        &self,
        uri: &str,
        version: i32,
        changes: &[TextEdit],
    ) -> Result<(), LspError> {
        let content_changes: Vec<Value> = changes
            .iter()
            .map(|edit| {
                json!({
                    "range": LspRange::from(edit.range),
                    "text": edit.new_text
                })
            })
            .collect();
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": content_changes
            }),
        )
        .await
    }

    /// Sends `textDocument/didChange` with incremental ranged edits using
    /// UTF-16 code-unit positions (`LspTextEdit`).
    pub async fn did_change_incremental_utf16(
        &self,
        uri: &str,
        version: i32,
        changes: &[crate::types::LspTextEdit],
    ) -> Result<(), LspError> {
        let content_changes: Vec<Value> = changes
            .iter()
            .map(|edit| {
                json!({
                    "range": edit.range,
                    "text": edit.new_text
                })
            })
            .collect();
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": content_changes
            }),
        )
        .await
    }

    /// Sends `textDocument/didSave`.
    pub async fn did_save(&self, uri: &str, text: Option<&str>) -> Result<(), LspError> {
        let mut params = json!({
            "textDocument": { "uri": uri }
        });
        if let Some(body) = text {
            params["text"] = Value::String(body.to_string());
        }
        self.notify("textDocument/didSave", params).await
    }

    /// Sends `textDocument/didClose`.
    pub async fn did_close(&self, uri: &str) -> Result<(), LspError> {
        self.notify(
            "textDocument/didClose",
            json!({
                "textDocument": { "uri": uri }
            }),
        )
        .await
    }

    /// Sends `textDocument/hover` and parses displayable hover text.
    pub async fn hover(&self, uri: &str, position: Position) -> Result<Option<LspHover>, LspError> {
        let span = tracing::debug_span!("lsp_hover", server = %self.server_cmd, %uri);
        let value = self
            .request(
                "textDocument/hover",
                json!({
                    "textDocument": { "uri": uri },
                    "position": LspPosition::from(position)
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .instrument(span)
            .await?;
        Ok(LspHover::from_json(&value))
    }

    /// Sends `textDocument/completion` and returns parsed completion items.
    pub async fn completion(
        &self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<LspCompletionItem>, LspError> {
        if self.utf16_positions.get() != Some(&true) {
            return Err(LspError::Protocol("Completion requires UTF-16 positions".into()));
        }
        let span = tracing::debug_span!("lsp_completion", server = %self.server_cmd, %uri);
        let value = self
            .request(
                "textDocument/completion",
                json!({
                    "textDocument": { "uri": uri },
                    "position": LspPosition::from(position)
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .instrument(span)
            .await?;
        Ok(LspCompletionItem::list_from_json(&value))
    }

    /// Sends `textDocument/definition` and returns parsed target locations.
    pub async fn goto_definition(
        &self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<LspLocation>, LspError> {
        self.goto_target(Navigation::Definition, uri, position).await
    }

    /// Request a single kind of navigation. An unavailable provider never
    /// falls back to another method, even if it has similar target ranges.
    pub async fn goto_target(
        &self,
        kind: Navigation,
        uri: &str,
        position: Position,
    ) -> Result<Vec<LspLocation>, LspError> {
        if !self.supports_navigation(kind) {
            return Err(LspError::Protocol("Navigation requires a UTF-16 provider".into()));
        }
        let span = tracing::debug_span!("lsp_definition", server = %self.server_cmd, ?kind, %uri);
        let value = self
            .request(
                kind.method(),
                json!({
                    "textDocument": { "uri": uri },
                    "position": LspPosition::from(position)
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .instrument(span)
            .await?;
        // Keep one overflow entry so the picker can report truncation. Never
        // turn a partial or malformed list into an automatic jump.
        if value.is_null() {
            return Ok(Vec::new());
        }
        let items = value.as_array().map_or(std::slice::from_ref(&value), Vec::as_slice);
        items
            .iter()
            .take(MAX_DEFINITIONS + 1)
            .map(|item| {
                kind.location(item)
                    .filter(|loc| !loc.uri.is_empty() && loc.uri.len() <= 8192)
                    .ok_or_else(|| LspError::Protocol("Invalid navigation location".into()))
            })
            .collect()
    }

    /// Sends `textDocument/formatting` and parses edits into `vsr_core::TextEdit`.
    pub async fn formatting(
        &self,
        uri: &str,
        tab_size: u32,
        insert_spaces: bool,
    ) -> Result<Vec<TextEdit>, LspError> {
        let span = tracing::debug_span!("lsp_formatting", server = %self.server_cmd, %uri);
        let value = self
            .request(
                "textDocument/formatting",
                json!({
                    "textDocument": { "uri": uri },
                    "options": {
                        "tabSize": tab_size,
                        "insertSpaces": insert_spaces
                    }
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .instrument(span)
            .await?;
        Ok(parse_lsp_text_edits(&value))
    }

    /// Sends `textDocument/signatureHelp`.
    pub async fn signature_help(
        &self,
        uri: &str,
        position: Position,
    ) -> Result<Option<LspSignatureHelp>, LspError> {
        let span = tracing::debug_span!("lsp_signature_help", server = %self.server_cmd, %uri);
        let value = self
            .request(
                "textDocument/signatureHelp",
                json!({
                    "textDocument": { "uri": uri },
                    "position": LspPosition::from(position)
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .instrument(span)
            .await?;
        Ok(LspSignatureHelp::from_json(&value))
    }

    /// Sends `textDocument/references`.
    pub async fn references(
        &self,
        uri: &str,
        position: Position,
        include_declaration: bool,
    ) -> Result<Vec<LspLocation>, LspError> {
        let span = tracing::debug_span!("lsp_references", server = %self.server_cmd, %uri);
        let value = self
            .request(
                "textDocument/references",
                json!({
                    "textDocument": { "uri": uri },
                    "position": LspPosition::from(position),
                    "context": { "includeDeclaration": include_declaration }
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .instrument(span)
            .await?;
        Ok(LspLocation::list_from_json(&value))
    }

    /// Sends `textDocument/rename` and parses workspace edits.
    pub async fn rename(
        &self,
        uri: &str,
        position: Position,
        new_name: &str,
    ) -> Result<Option<LspWorkspaceEdit>, LspError> {
        let span = tracing::debug_span!("lsp_rename", server = %self.server_cmd, %uri);
        let value = self
            .request(
                "textDocument/rename",
                json!({
                    "textDocument": { "uri": uri },
                    "position": LspPosition::from(position),
                    "newName": new_name
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .instrument(span)
            .await?;
        Ok(LspWorkspaceEdit::from_json(&value))
    }

    /// Sends `textDocument/codeAction`.
    pub async fn code_action(
        &self,
        uri: &str,
        range: Range,
        diagnostics: &[Diagnostic],
    ) -> Result<Vec<LspCodeAction>, LspError> {
        let span = tracing::debug_span!("lsp_code_action", server = %self.server_cmd, %uri);
        let lsp_diags: Vec<Value> = diagnostics.iter().map(core_diagnostic_to_lsp_json).collect();
        let value = self
            .request(
                "textDocument/codeAction",
                json!({
                    "textDocument": { "uri": uri },
                    "range": LspRange::from(range),
                    "context": { "diagnostics": lsp_diags }
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .instrument(span)
            .await?;
        Ok(LspCodeAction::list_from_json(&value))
    }

    /// Sends `textDocument/documentSymbol`.
    pub async fn document_symbol(&self, uri: &str) -> Result<Vec<LspDocumentSymbol>, LspError> {
        let span = tracing::debug_span!("lsp_document_symbol", server = %self.server_cmd, %uri);
        let value = self
            .request(
                "textDocument/documentSymbol",
                json!({
                    "textDocument": { "uri": uri }
                }),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .instrument(span)
            .await?;
        Ok(LspDocumentSymbol::list_from_json(&value))
    }

    /// Sends a generic JSON-RPC 2.0 request and waits up to `timeout` for its response.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, LspError> {
        self.request_bounded(method, params, timeout, usize::MAX, std::future::pending()).await
    }

    async fn request_bounded(
        &self,
        method: &str,
        mut params: Value,
        timeout: Duration,
        max_bytes: usize,
        cancel: impl std::future::Future<Output = ()>,
    ) -> Result<Value, LspError> {
        if let Some(workspace) = &self.workspace {
            workspace.outgoing(method, &mut params)?;
        }
        if method == "initialize" {
            let _ = self
                .folder_list
                .set(params.get("workspaceFolders").cloned().unwrap_or(Value::Null));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let span = tracing::debug_span!("lsp_request", server = %self.server_cmd, method, id);

        let fut = async move {
            let (tx, rx) = oneshot::channel();
            {
                let mut map = self.pending.lock().await;
                map.insert(id, Pending { tx, max_bytes });
            }

            let payload = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params
            }))?;

            let exchange = async {
                self.send_raw_frame(payload).await?;
                rx.await.map_err(|_| LspError::Closed)?
            };
            let result = tokio::select! {
                biased;
                _ = cancel => {
                    self.pending.lock().await.remove(&id);
                    let _ = tokio::time::timeout(
                        Duration::from_millis(100),
                        self.notify("$/cancelRequest", json!({"id": id})),
                    ).await;
                    return Err(LspError::Closed);
                }
                result = tokio::time::timeout(timeout, exchange) => match result {
                    Ok(result) => result,
                    Err(_) => Err(LspError::Timeout(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX))),
                }
            };
            if result.is_err() {
                self.pending.lock().await.remove(&id);
            }
            result
        };

        let mut result = fut.instrument(span).await?;
        if let Some(workspace) = &self.workspace {
            workspace.response(method, &mut result)?;
        }
        Ok(result)
    }

    /// Sends a JSON-RPC 2.0 notification (no response expected).
    pub async fn notify(&self, method: &str, mut params: Value) -> Result<(), LspError> {
        if let Some(workspace) = &self.workspace {
            workspace.outgoing(method, &mut params)?;
        }
        let payload = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }))?;
        self.send_raw_frame(payload).await
    }

    /// Gracefully shuts down the server using default timeouts.
    pub async fn shutdown(&self) -> Result<ShutdownOutcome, LspError> {
        self.shutdown_with_timeout(DEFAULT_SHUTDOWN_GRACE, DEFAULT_KILL_WAIT).await
    }

    /// Performs protocol shutdown (`shutdown` -> `exit` -> explicit stdin EOF), waits up to
    /// `graceful_timeout`, and escalates to `start_kill()` + `wait()` up to `kill_timeout` if the
    /// child has not exited.
    pub async fn shutdown_with_timeout(
        &self,
        graceful_timeout: Duration,
        kill_timeout: Duration,
    ) -> Result<ShutdownOutcome, LspError> {
        let span = tracing::info_span!("lsp_shutdown", server = %self.server_cmd);
        async move {
            self.status.store(encode_status(LspStatus::ShuttingDown), Ordering::Release);

            // Best-effort protocol shutdown/exit before closing the write pipe.
            let _ = self.request("shutdown", Value::Null, graceful_timeout).await;
            let _ = tokio::time::timeout(graceful_timeout, self.notify("exit", Value::Null)).await;

            // Explicitly close the taken ChildStdin so EOF-driven servers exit promptly.
            self.close_stdin().await;

            let outcome = self.reap_child(graceful_timeout, kill_timeout).await?;

            // Join reader/writer/stderr tasks so no dangling handles remain.
            let tasks = {
                let mut guard = self.tasks.lock().await;
                std::mem::take(&mut *guard)
            };
            for task in tasks {
                let _ = tokio::time::timeout(kill_timeout, task).await;
            }

            self.status.store(encode_status(LspStatus::Stopped), Ordering::Release);
            Ok(outcome)
        }
        .instrument(span)
        .await
    }

    async fn send_raw_frame(&self, payload: Vec<u8>) -> Result<(), LspError> {
        let sender = {
            let guard = self.writer_tx.lock().await;
            guard.clone()
        };
        let Some(tx) = sender else {
            return Err(LspError::Closed);
        };
        tx.send(WriterCmd::Frame(payload)).await.map_err(|_| LspError::Closed)
    }

    async fn close_stdin(&self) {
        let sender = {
            let mut guard = self.writer_tx.lock().await;
            guard.take()
        };
        if let Some(tx) = sender {
            let (ack_tx, ack_rx) = oneshot::channel();
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                if tx.send(WriterCmd::CloseStdin(ack_tx)).await.is_ok() {
                    let _ = ack_rx.await;
                }
            })
            .await;
        }
    }

    async fn reap_child(
        &self,
        graceful_timeout: Duration,
        kill_timeout: Duration,
    ) -> Result<ShutdownOutcome, LspError> {
        let mut child_guard = self.child.lock().await;
        let Some(mut child) = child_guard.take() else {
            return Ok(ShutdownOutcome::AlreadyExited);
        };

        // Keep `child` owned outside the timeout future so cancellation never leaks it.
        match tokio::time::timeout(graceful_timeout, child.wait()).await {
            Ok(Ok(status)) => Ok(ShutdownOutcome::ExitedGracefully { exit_code: status.code() }),
            Ok(Err(err)) => Err(LspError::Io(err)),
            Err(_) => {
                if !graceful_timeout.is_zero() {
                    tracing::warn!(
                        server = %self.server_cmd,
                        timeout_ms = u64::try_from(graceful_timeout.as_millis()).unwrap_or(u64::MAX),
                        "LSP server did not exit gracefully; escalating to kill"
                    );
                }
                if let Err(err) = child.start_kill() {
                    tracing::debug!(error = %err, "start_kill failed (process may have raced exit)");
                }
                match tokio::time::timeout(kill_timeout, child.wait()).await {
                    Ok(Ok(status)) => {
                        Ok(ShutdownOutcome::KilledAfterTimeout { exit_code: status.code() })
                    }
                    Ok(Err(err)) => Err(LspError::Io(err)),
                    Err(_) => {
                        // Put the child handle back so ownership is never lost on second timeout.
                        *child_guard = Some(child);
                        Err(LspError::Timeout(
                            u64::try_from(kill_timeout.as_millis()).unwrap_or(u64::MAX),
                        ))
                    }
                }
            }
        }
    }
}

/// Converts a local filesystem path into a `file://` URI string.
#[must_use]
pub fn path_to_file_uri(path: &Path) -> String {
    let raw = normalize_extended_windows_path(&path.to_string_lossy()).replace('\\', "/");
    let mut encoded = String::with_capacity(raw.len() + 16);
    encoded.push_str("file://");
    if !raw.starts_with('/') {
        encoded.push('/');
    }
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                encoded.push(char::from(byte));
            }
            other => {
                encoded.push('%');
                encoded.push(hex_upper(other >> 4));
                encoded.push(hex_upper(other & 0x0F));
            }
        }
    }
    encoded
}

/// Normalizes a Windows extended-length path (`\\?\" prefix) to its standard
/// form so it can be converted to a standard file URI: `\\?\C:\...` becomes
/// `C:\...`, and `\\?\UNC\server\share` becomes `\\server\share`. The
/// forward-slash variants (`//?/C:/...`, `//?/UNC/server/share`) produced when
/// such paths appear inside URIs are accepted as well. All other inputs,
/// including Unix paths and plain drive/UNC paths, are returned unchanged.
#[must_use]
pub fn normalize_extended_windows_path(path: &str) -> String {
    let bytes = path.as_bytes();
    let has_prefix = bytes.starts_with(b"\\\\?\\") || bytes.starts_with(b"//?/");
    if !has_prefix {
        return path.to_owned();
    }
    let rest = &path[4..];
    let rest_bytes = rest.as_bytes();
    if rest_bytes.len() >= 4
        && (rest_bytes[..4].eq_ignore_ascii_case(b"unc\\")
            || rest_bytes[..4].eq_ignore_ascii_case(b"unc/"))
    {
        // `\\?\UNC\server\share` -> `\\server\share`,
        // `//?/UNC/server/share` -> `//server/share`.
        let sep = if rest_bytes[3] == b'\\' { "\\" } else { "/" };
        return format!("{sep}{sep}{}", &rest[4..]);
    }
    rest.to_owned()
}

const fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

async fn handle_incoming_message(
    payload: &[u8],
    pending: &PendingMap,
    diagnostics_tx: &watch::Sender<DiagnosticsMap>,
    refresh_tx: &Refresh,
    replies: &mpsc::Sender<Vec<u8>>,
    workspace: Option<&WorkspaceMap>,
    folders: Option<&Value>,
) -> Result<(), LspError> {
    // Serde also accepts positional arrays for structs. LSP has no batch mode.
    if payload.iter().find(|c| !c.is_ascii_whitespace()) != Some(&b'{') {
        return Ok(());
    }
    let msg: rpc::Message<'_> = match serde_json::from_slice(payload) {
        Ok(val) => val,
        Err(err) => {
            tracing::warn!(error = %err, "Failed to parse incoming LSP JSON message");
            return Ok(());
        }
    };

    // Response to a client request has `id` and no `method`.
    let Some(method) = msg.method.as_deref() else {
        if let Some(id) = msg.id.and_then(|id| id.get().parse::<i64>().ok()) {
            let sender = pending.lock().await.remove(&id);
            if let Some(Pending { tx, max_bytes }) = sender {
                // Check the raw frame before materializing untrusted JSON arrays.
                let result = if payload.len() > max_bytes {
                    Err(LspError::FrameTooLarge { size: payload.len(), max: max_bytes })
                } else {
                    msg.response()
                };
                let _ = tx.send(result);
            }
        }
        return Ok(());
    };

    // Server requests use an independent ID space. A server may wait for
    // this reply before it can finish handling one of our pending requests.
    if msg.id.is_some() {
        let Some(id) = msg.request_id() else {
            tracing::debug!("Ignoring invalid or oversized LSP request ID");
            return Ok(());
        };
        // The reader must not wait on the writer. Reserve a slot before encoding.
        let reply = replies.try_reserve().map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => {
                LspError::Protocol("LSP reply queue is full".into())
            }
            mpsc::error::TrySendError::Closed(_) => LspError::Closed,
        })?;
        let response = match method {
            "workspace/semanticTokens/refresh" => {
                refresh_tx.semantic.send_modify(|revision| *revision = revision.wrapping_add(1));
                json!({"jsonrpc":"2.0", "id":id, "result":null})
            }
            "workspace/inlayHint/refresh" => {
                refresh_tx.inlay.send_modify(|revision| *revision = revision.wrapping_add(1));
                json!({"jsonrpc":"2.0", "id":id, "result":null})
            }
            "client/registerCapability" | "client/unregisterCapability" => {
                let accepted = refresh_tx.providers.get().is_some_and(|providers| {
                    providers.update(method, msg.params, &refresh_tx.inlay)
                });
                if accepted {
                    json!({"jsonrpc":"2.0", "id":id, "result":null})
                } else {
                    json!({"jsonrpc":"2.0", "id":id, "error":{
                        "code":-32602, "message":"Invalid or unsupported capability registration"
                    }})
                }
            }
            "workspace/workspaceFolders" => {
                json!({"jsonrpc":"2.0", "id":id, "result":folders})
            }
            "workspace/configuration" => msg.configuration_reply(id),
            _ => {
                json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32601, "message":"Method not found"}})
            }
        };
        reply.send(serde_json::to_vec(&response)?);
        return Ok(());
    }

    if method == "experimental/serverStatus" {
        refresh_tx.server_status(msg.params);
    } else if method == "textDocument/publishDiagnostics" {
        if let Some(params_val) = msg.params {
            match serde_json::from_str::<PublishDiagnosticsParams>(params_val.get()) {
                Ok(params) => {
                    let converted: Vec<Diagnostic> =
                        params.diagnostics.iter().map(lsp_diagnostic_to_core).collect();
                    let uri = if let Some(workspace) = workspace {
                        let Ok(uri) = workspace.incoming_uri(&params.uri) else { return Ok(()) };
                        uri
                    } else {
                        params.uri
                    };
                    diagnostics_tx.send_modify(|map| {
                        map.insert(uri, converted);
                    });
                }
                Err(err) => {
                    tracing::debug!(error = %err, "Invalid publishDiagnostics payload");
                }
            }
        }
    }
    Ok(())
}

async fn fail_all_pending(pending: &PendingMap) {
    let entries: Vec<_> = pending.lock().await.drain().collect();
    for (_, Pending { tx, .. }) in entries {
        let _ = tx.send(Err(LspError::Closed));
    }
}

const MAX_CONFIG_ITEMS: usize = 4096;

fn configuration_reply(id: &Value, count: Option<usize>) -> Value {
    // Bound the reply before allocating one JSON null per requested section.
    match count {
        Some(n) if n <= MAX_CONFIG_ITEMS => {
            json!({"jsonrpc":"2.0", "id":id, "result":vec![(); n]})
        }
        _ => json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32602,
            "message":"Expected a bounded array of configuration items"}}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_reply_limits_and_preserves_request_id() {
        let id = json!("request");
        for n in [0, 1, MAX_CONFIG_ITEMS] {
            let reply = configuration_reply(&id, Some(n));
            assert_eq!(reply["result"], Value::Array(vec![Value::Null; n]));
            assert_eq!(reply["id"], id);
        }
        for bad in [None, Some(MAX_CONFIG_ITEMS + 1)] {
            let reply = configuration_reply(&id, bad);
            assert_eq!(reply["error"]["code"], -32602);
            assert_eq!(reply["id"], id);
            assert!(reply.get("result").is_none());
        }
    }

    #[test]
    fn path_to_file_uri_unix_absolute_path() {
        assert_eq!(path_to_file_uri(Path::new("/tmp/my file.rs")), "file:///tmp/my%20file.rs");
    }

    #[test]
    fn path_to_file_uri_windows_drive_letter() {
        assert_eq!(
            path_to_file_uri(Path::new(r"C:\Users\Test\my file.rs")),
            "file:///C:/Users/Test/my%20file.rs"
        );
    }

    #[test]
    fn path_to_file_uri_extended_windows_drive_path() {
        assert_eq!(
            path_to_file_uri(Path::new(r"\\?\C:\Users\Test\my file.rs")),
            "file:///C:/Users/Test/my%20file.rs"
        );
    }

    #[test]
    fn path_to_file_uri_extended_windows_unc_path() {
        assert_eq!(
            path_to_file_uri(Path::new(r"\\?\UNC\server\share\my file.rs")),
            "file:////server/share/my%20file.rs"
        );
        assert_eq!(
            path_to_file_uri(Path::new(r"\\server\share\my file.rs")),
            "file:////server/share/my%20file.rs"
        );
    }

    #[test]
    fn normalize_extended_windows_path_variants() {
        assert_eq!(normalize_extended_windows_path(r"\\?\C:\Users\Test"), r"C:\Users\Test");
        assert_eq!(normalize_extended_windows_path(r"\\?\UNC\server\share"), r"\\server\share");
        assert_eq!(normalize_extended_windows_path("//?/C:/Users/Test"), "C:/Users/Test");
        assert_eq!(normalize_extended_windows_path("//?/UNC/server/share"), "//server/share");
        assert_eq!(normalize_extended_windows_path("//?/unc/server/share"), "//server/share");
        assert_eq!(normalize_extended_windows_path("/tmp/plain"), "/tmp/plain");
        assert_eq!(normalize_extended_windows_path(r"C:\plain"), r"C:\plain");
        assert_eq!(normalize_extended_windows_path(r"\\server\share"), r"\\server\share");
    }
}
