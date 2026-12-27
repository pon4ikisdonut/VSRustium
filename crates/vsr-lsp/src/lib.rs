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
    DapBreakpoint, DapEvent, DapLaunchConfig, DapSession, DapStackFrame, DapState, DapThread,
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
    lsp_diagnostic_to_core, LspCompletionItem, LspDiagnostic, LspHover, LspLocation, LspPosition,
    LspRange, LspStatus, PublishDiagnosticsParams, ShutdownOutcome,
};
