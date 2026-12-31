//! Async LSP client, cancellation-safe `Content-Length` framing, DAP session foundation,
//! and VS Code `.vsix` extension manifest registry for VSRustium.

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used)]

pub mod client;
pub mod codec;
pub mod dap;
pub mod error;
pub mod extensions;
pub mod servers;
pub mod types;

pub use client::{path_to_file_uri, LspClient};
pub use codec::{encode_frame, LspFrameCodec, LspFrameReader, LspFrameWriter};
pub use dap::{
    discover_debug_adapters, DapBreakpoint, DapBreakpointSpec, DapEvaluateResult, DapEvent,
    DapLaunchConfig, DapScope, DapSession, DapStackFrame, DapState, DapThread, DapVariable,
    DebugAdapterSpec, DiscoveredDebugAdapter, DEFAULT_DEBUG_ADAPTERS,
};
pub use error::{DiagnosticsMap, ExtensionError, LspError};
pub use extensions::{
    default_vscode_extensions_dir, ContributedCommand, ContributedGrammar, ContributedKeybinding,
    ContributedLanguage, ContributedSnippet, ContributedTheme, ExtensionContributes,
    ExtensionManifest, ExtensionRegistry, ExtensionSource, InstalledExtension,
};
pub use servers::{
    default_server_for_language, discover_available_servers, find_in_path, DiscoveredServer,
    LspServerSpec, DEFAULT_SERVERS,
};
pub use types::{
    core_diagnostic_to_lsp_json, extract_hover_text, lsp_diagnostic_to_core, parse_lsp_text_edit,
    parse_lsp_text_edits, LspCodeAction, LspCompletionEdit, LspCompletionItem, LspDiagnostic,
    LspDocumentSymbol, LspHover, LspLocation, LspParameterInfo, LspPosition, LspRange,
    LspSignatureHelp, LspSignatureInfo, LspStatus, LspTextEdit, LspWorkspaceEdit,
    PublishDiagnosticsParams, ShutdownOutcome, TextDocumentSyncKind,
};
