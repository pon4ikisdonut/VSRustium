use crate::diagnostic::Diagnostic;
use crate::language::LanguageId;
use crate::primitives::DocumentId;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Kind of filesystem change event reported by the watcher subsystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileChangeKind {
    Created,
    Modified,
    Removed,
    Renamed,
    Other,
}

/// Severity level for user-facing toast notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NotificationLevel {
    Info,
    Warning,
    Error,
}

/// Lifecycle state of a language server client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LspServerState {
    Stopped,
    Starting,
    Running { server_name: String },
    Unavailable { reason: String },
    Failed { error: String },
}

/// Decoupled event messages sent from async subsystems to the UI loop.
#[derive(Debug, Clone)]
pub enum VsrEvent {
    FileChanged { path: PathBuf, kind: FileChangeKind },
    DiagnosticsUpdated { path: PathBuf, diagnostics: Vec<Diagnostic> },
    DocumentSaved { document_id: DocumentId, path: PathBuf },
    LspStatusChanged { language: LanguageId, state: LspServerState },
    GitStatusRefreshed { repo_root: PathBuf },
    TerminalOutput { terminal_id: u64 },
    TerminalExited { terminal_id: u64, exit_code: Option<u32> },
    SettingsReloaded,
    ThemeChanged { theme_name: String },
    Notification { level: NotificationLevel, message: String },
    LogMessage { target: String, level: NotificationLevel, message: String },
}
