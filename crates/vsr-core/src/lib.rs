//! Core domain primitives, commands, diagnostics, errors, paths, and events for VSRustium.

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used)]

pub mod command;
pub mod diagnostic;
pub mod error;
pub mod event;
pub mod language;
pub mod paths;
pub mod primitives;

pub use command::{builtin_commands, find_command, CommandDescriptor, CommandId};
pub use diagnostic::{Diagnostic, DiagnosticCounts, DiagnosticSeverity};
pub use error::{Result, VsrError};
pub use event::{FileChangeKind, LspServerState, NotificationLevel, VsrEvent};
pub use language::LanguageId;
pub use paths::AppPaths;
pub use primitives::{DocumentId, LineEnding, Position, Range, Selection, TextEdit};
