//! Non-blocking async LSP client manager bridging `vsr_lsp::LspClient` to the UI thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use vsr_core::{Diagnostic, LanguageId, LspServerState, Position, TextEdit};
use vsr_lsp::{
    default_server_for_language, extract_hover_text, find_in_path, path_to_file_uri, LspClient,
    LspCompletionItem, LspLocation,
};

use crate::state::AsyncMessage;

/// Tracks spawned language server clients per language and dispatches async LSP requests.
pub struct LspHost {
    runtime: Arc<Runtime>,
    clients: HashMap<LanguageId, Arc<LspClient>>,
    starting: HashMap<LanguageId, bool>,
    root_path: Option<PathBuf>,
    tx: mpsc::UnboundedSender<AsyncMessage>,
    repaint_cb: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl LspHost {
    /// Creates an empty LSP host bound to the application Tokio runtime.
    pub fn new(runtime: Arc<Runtime>, tx: mpsc::UnboundedSender<AsyncMessage>) -> Self {
        Self {
            runtime,
            clients: HashMap::new(),
            starting: HashMap::new(),
            root_path: None,
            tx,
            repaint_cb: None,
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
                    match client.initialize().await {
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
        let Some(client) = self.client(lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        self.runtime.spawn(async move {
            let _ = client.did_open(&uri, lang, version, &text).await;
        });
    }

    /// Sends `textDocument/didChange` (full sync) asynchronously if a server is running.
    pub fn did_change(&self, path: &Path, lang: LanguageId, version: i32, text: String) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        self.runtime.spawn(async move {
            let _ = client.did_change(&uri, version, &text).await;
        });
    }

    /// Sends `textDocument/didSave` asynchronously if a server is running.
    pub fn did_save(&self, path: &Path, lang: LanguageId) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        self.runtime.spawn(async move {
            let _ = client.did_save(&uri, None).await;
        });
    }

    /// Sends `textDocument/didClose` asynchronously if a server is running.
    pub fn did_close(&self, path: &Path, lang: LanguageId) {
        let Some(client) = self.client(lang) else {
            return;
        };
        let uri = path_to_file_uri(path);
        self.runtime.spawn(async move {
            let _ = client.did_close(&uri).await;
        });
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

/// Converts a `file://` URI into a local filesystem `PathBuf`.
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let decoded = percent_decode(rest);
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

/// Applies non-overlapping LSP `TextEdit`s cleanly to a string (sorted bottom-up).
pub fn apply_text_edits(text: &str, mut edits: Vec<TextEdit>) -> String {
    edits.sort_by(|a, b| {
        b.range
            .start
            .line
            .cmp(&a.range.start.line)
            .then_with(|| b.range.start.character.cmp(&a.range.start.character))
    });
    let mut out = text.to_owned();
    for edit in edits {
        let s = pos_to_byte_offset(&out, edit.range.start);
        let e = pos_to_byte_offset(&out, edit.range.end).max(s);
        if s <= out.len() && e <= out.len() && out.is_char_boundary(s) && out.is_char_boundary(e) {
            out.replace_range(s..e, &edit.new_text);
        }
    }
    out
}

fn pos_to_byte_offset(text: &str, pos: Position) -> usize {
    let mut byte_idx = 0usize;
    for (cur_line, chunk) in text.split_inclusive('\n').enumerate() {
        if cur_line == pos.line {
            for (col, (rel_b, ch)) in chunk.char_indices().enumerate() {
                if col == pos.character || ch == '\n' {
                    return byte_idx + rel_b;
                }
            }
            return byte_idx + chunk.len();
        }
        byte_idx += chunk.len();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_file_uri_round_trip() {
        let path = file_uri_to_path("file:///tmp/my%20file.rs").expect("decode uri");
        assert_eq!(path, PathBuf::from("/tmp/my file.rs"));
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
}
