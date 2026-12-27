//! Integrated PTY terminal emulator backed by `portable-pty` and `vt100`.

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used)]

pub mod color;
pub mod error;
pub mod keys;
pub mod manager;
pub mod session;

pub use color::{xterm_256_to_rgb, TerminalColor};
pub use error::TerminalError;
pub use keys::{encode_key_event, wrap_paste, TerminalKey, TerminalKeyMods};
pub use manager::{TerminalManager, TerminalTab};
pub use session::{
    default_shell, OutputCallback, TerminalCell, TerminalExitStatus, TerminalId, TerminalSession,
    TerminalSnapshot, TerminalSpawnOptions,
};
