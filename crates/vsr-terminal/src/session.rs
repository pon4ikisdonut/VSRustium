use std::fmt;
use std::io::{Read, Write};
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::color::TerminalColor;
use crate::error::TerminalError;

#[cfg(windows)]
mod conpty;

const DEFAULT_ROWS: u16 = 24;
const DEFAULT_COLS: u16 = 80;
const DEFAULT_SCROLLBACK: usize = 1000;
const READER_BUF_SIZE: usize = 16 * 1024;
const SHUTDOWN_GRACE: Duration = Duration::from_millis(150);
const SHUTDOWN_POLL: Duration = Duration::from_millis(10);

/// Unique identifier for a terminal tab/session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalId(pub u64);

impl TerminalId {
    #[must_use]
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for TerminalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "term:{}", self.0)
    }
}

/// Callback invoked from the PTY reader thread whenever new output is parsed.
pub type OutputCallback = Arc<dyn Fn() + Send + Sync + 'static>;

/// A non-blocking observer scoped to this PTY only. The last notification
/// uses None, independently of the exit status of the original child.
pub type OutputTap = Arc<dyn Fn(Option<&[u8]>) + Send + Sync + 'static>;

/// Configuration used when spawning a [`TerminalSession`].
#[derive(Clone)]
pub struct TerminalSpawnOptions {
    /// Shell executable path or name. Defaults to `$SHELL`, then `/bin/bash`, then `/bin/sh`.
    pub shell: Option<String>,
    /// Optional CLI arguments passed to the shell or command.
    pub args: Vec<String>,
    /// Optional initial working directory.
    pub cwd: Option<PathBuf>,
    /// Extra environment variables (merged on top of `TERM=xterm-256color`).
    pub env: Vec<(String, String)>,
    /// Initial terminal row count.
    pub rows: u16,
    /// Initial terminal column count.
    pub cols: u16,
    /// Maximum number of scrollback lines retained by the parser.
    pub scrollback: usize,
    /// Optional non-blocking callback invoked after each output chunk (e.g. `ctx.request_repaint()`).
    pub on_output: Option<OutputCallback>,
    /// Optional observer for raw output before terminal wrapping or scrollback.
    pub output_tap: Option<OutputTap>,
    /// Optional external [`Notify`] handle to wake async observers on output or exit.
    pub notify: Option<Arc<Notify>>,
}

impl Default for TerminalSpawnOptions {
    fn default() -> Self {
        Self {
            shell: None,
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            rows: DEFAULT_ROWS,
            cols: DEFAULT_COLS,
            scrollback: DEFAULT_SCROLLBACK,
            on_output: None,
            output_tap: None,
            notify: None,
        }
    }
}

impl TerminalSpawnOptions {
    #[must_use]
    pub fn with_shell(mut self, shell: impl Into<String>) -> Self {
        self.shell = Some(shell.into());
        self
    }

    #[must_use]
    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    #[must_use]
    pub fn with_size(mut self, rows: u16, cols: u16) -> Self {
        self.rows = rows.max(1);
        self.cols = cols.max(1);
        self
    }

    #[must_use]
    pub fn with_scrollback(mut self, lines: usize) -> Self {
        self.scrollback = lines;
        self
    }

    #[must_use]
    pub fn with_env(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.env.push((key.into(), val.into()));
        self
    }

    #[must_use]
    pub fn with_on_output(mut self, cb: OutputCallback) -> Self {
        self.on_output = Some(cb);
        self
    }

    #[must_use]
    pub fn with_notify(mut self, notify: Arc<Notify>) -> Self {
        self.notify = Some(notify);
        self
    }
}

/// Captured exit status of a terminal child process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalExitStatus {
    pub exit_code: u32,
    pub signal: Option<String>,
}

impl TerminalExitStatus {
    #[must_use]
    pub fn success(&self) -> bool {
        self.exit_code == 0 && self.signal.is_none()
    }
}

/// Styled character cell produced by [`TerminalSession::snapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalCell {
    pub ch: char,
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub is_wide: bool,
    pub is_wide_continuation: bool,
}

impl Default for TerminalCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: TerminalColor::Default,
            bg: TerminalColor::Default,
            bold: false,
            italic: false,
            underline: false,
            inverse: false,
            is_wide: false,
            is_wide_continuation: false,
        }
    }
}

/// Immutable point-in-time snapshot of the terminal screen grid and cursor state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSnapshot {
    pub rows: u16,
    pub cols: u16,
    /// Row-major cell buffer of length `rows * cols`.
    pub cells: Vec<TerminalCell>,
    /// Cursor `(row, col)` zero-based coordinates.
    pub cursor: (u16, u16),
    pub cursor_visible: bool,
    /// Total scrollback offset currently applied to the view (0 = live bottom).
    pub scrollback_offset: usize,
    /// Whether the alternate screen buffer (e.g. vim, less, htop) is active.
    pub alternate_screen: bool,
    /// Current terminal title set via OSC 0/2 sequences.
    pub title: String,
    /// Whether the underlying shell process appears to still be running.
    pub alive: bool,
    bracketed_paste: bool,
    application_cursor: bool,
    bell_count: usize,
}

impl TerminalSnapshot {
    /// Returns `true` when bracketed paste mode (`CSI ? 2004 h`) is enabled.
    #[must_use]
    pub const fn bracketed_paste(&self) -> bool {
        self.bracketed_paste
    }

    /// Returns `true` when application cursor key mode (`DECCKM`, `CSI ? 1 h`) is enabled.
    #[must_use]
    pub const fn application_cursor(&self) -> bool {
        self.application_cursor
    }

    /// Returns the cumulative count of audible BEL (`\x07`) events seen by the parser.
    #[must_use]
    pub const fn bell_count(&self) -> usize {
        self.bell_count
    }

    /// Returns the cell at `(row, col)` if in bounds.
    #[must_use]
    pub fn cell(&self, row: u16, col: u16) -> Option<&TerminalCell> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        let idx = usize::from(row) * usize::from(self.cols) + usize::from(col);
        self.cells.get(idx)
    }

    /// Returns the trimmed text content of a single row.
    #[must_use]
    pub fn row_text(&self, row: u16) -> String {
        if row >= self.rows {
            return String::new();
        }
        let start = usize::from(row) * usize::from(self.cols);
        let end = start + usize::from(self.cols);
        let Some(slice) = self.cells.get(start..end) else {
            return String::new();
        };
        let mut s = String::with_capacity(usize::from(self.cols));
        for cell in slice {
            if !cell.is_wide_continuation {
                s.push(cell.ch);
            }
        }
        while s.ends_with(' ') {
            s.pop();
        }
        s
    }

    /// Returns all visible rows joined by `\n` (trailing spaces trimmed per line).
    #[must_use]
    pub fn plain_text(&self) -> String {
        let mut out = Vec::with_capacity(usize::from(self.rows));
        for row in 0..self.rows {
            out.push(self.row_text(row));
        }
        out.join("\n")
    }
}

/// Resolves the default shell executable for this platform/environment.
#[must_use]
pub fn default_shell() -> String {
    #[cfg(unix)]
    {
        if let Ok(shell) = std::env::var("SHELL") {
            if !shell.trim().is_empty() && Path::new(&shell).exists() {
                return shell;
            }
        }
        for candidate in ["/bin/bash", "/bin/zsh", "/bin/sh"] {
            if Path::new(candidate).exists() {
                return candidate.to_string();
            }
        }
        "/bin/sh".to_string()
    }
    #[cfg(windows)]
    {
        std::env::var("COMSPEC").unwrap_or_else(|_| "powershell.exe".to_string())
    }
}

struct PtyHandles {
    master: Option<Box<dyn MasterPty + Send>>,
    writer: Option<SyncSender<Vec<u8>>>,
    queued: Arc<AtomicUsize>,
    child: Option<Box<dyn Child + Send + Sync>>,
    reader_thread: Option<JoinHandle<()>>,
}

/// An active integrated terminal session backed by a real PTY and a `vt100` parser.
pub struct TerminalSession {
    shell: String,
    parser: Arc<Mutex<vt100::Parser>>,
    handles: Mutex<PtyHandles>,
    size: Mutex<(u16, u16)>,
    resize_lock: Mutex<()>,
    alive: Arc<AtomicBool>,
    stop_reader: Arc<AtomicBool>,
    exit_status: Arc<Mutex<Option<TerminalExitStatus>>>,
    notify: Arc<Notify>,
    scrollback_limit: usize,
}

impl TerminalSession {
    /// Spawns a new terminal session using the provided options.
    pub fn spawn(opts: TerminalSpawnOptions) -> Result<Self, TerminalError> {
        let rows = opts.rows.max(1);
        let cols = opts.cols.max(1);
        let scrollback = opts.scrollback;
        let shell = opts.shell.unwrap_or_else(default_shell);

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| TerminalError::PtyOpen(e.to_string()))?;

        #[cfg(windows)]
        let mut cmd = CommandBuilder::new(conpty::program(&shell).as_ref());
        #[cfg(not(windows))]
        let mut cmd = CommandBuilder::new(&shell);
        // On Windows portable-pty refreshes PATH from the registry. That loses
        // toolchains added by the developer shell that launched this window.
        // Explicit terminal and task environment entries still win below.
        #[cfg(windows)]
        if let Some(path) = std::env::var_os("PATH") {
            cmd.env("PATH", path);
        }
        for arg in &opts.args {
            cmd.arg(arg);
        }
        if let Some(cwd) = &opts.cwd {
            #[cfg(windows)]
            let cwd = conpty::working_directory(&shell, cwd)?;
            cmd.cwd(cwd);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        for (key, val) in &opts.env {
            cmd.env(key, val);
        }

        let mut reader =
            pair.master.try_clone_reader().map_err(|e| TerminalError::PtyIo(e.to_string()))?;
        let writer = pair.master.take_writer().map_err(|e| TerminalError::PtyIo(e.to_string()))?;
        #[cfg(windows)]
        let writer = Arc::new(Mutex::new(writer));
        #[cfg(windows)]
        let mut initial_cursor = conpty::initial_cursor(&writer);

        // Never wait on a full PTY from a UI or lifecycle operation.
        let (input, pending) = sync_channel::<Vec<u8>>(256);
        let queued = Arc::new(AtomicUsize::new(0));
        let outstanding = Arc::clone(&queued);
        std::thread::Builder::new()
            .name("vsr-pty-writer".into())
            .spawn(move || {
                #[cfg(not(windows))]
                let mut writer = writer;
                while let Ok(bytes) = pending.recv() {
                    #[cfg(windows)]
                    let mut writer = lock_unpoisoned(&writer);
                    if let Err(error) = writer.write_all(&bytes).and_then(|_| writer.flush()) {
                        tracing::warn!(%error, "Terminal input closed");
                        break;
                    }
                    outstanding.fetch_sub(bytes.len(), Ordering::Relaxed);
                }
            })
            .map_err(|err| TerminalError::PtyIo(err.to_string()))?;

        let parser = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, scrollback)));
        let alive = Arc::new(AtomicBool::new(true));
        let stop_reader = Arc::new(AtomicBool::new(false));
        let exit_status = Arc::new(Mutex::new(None));
        let notify = opts.notify.unwrap_or_else(|| Arc::new(Notify::new()));

        let reader_parser = Arc::clone(&parser);
        let reader_alive = Arc::clone(&alive);
        let reader_stop = Arc::clone(&stop_reader);
        let reader_notify = Arc::clone(&notify);
        let reader_cb = opts.on_output;
        let tap = opts.output_tap;

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| TerminalError::Spawn { shell: shell.clone(), reason: e.to_string() })?;
        // Explicitly drop the slave side in the parent so EOF/EIO is delivered promptly on exit.
        drop(pair.slave);

        let reader_thread =
            match std::thread::Builder::new().name("vsr-pty-reader".to_string()).spawn(move || {
                let mut buf = [0u8; READER_BUF_SIZE];
                while !reader_stop.load(Ordering::Acquire) {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(_) if reader_stop.load(Ordering::Acquire) => break,
                        Ok(n) => {
                            #[cfg(windows)]
                            initial_cursor(&buf[..n]);
                            if let Some(tap) = &tap {
                                tap(Some(&buf[..n]));
                            }
                            {
                                let mut guard = lock_unpoisoned(&reader_parser);
                                guard.process(&buf[..n]);
                            }
                            reader_notify.notify_waiters();
                            if let Some(cb) = &reader_cb {
                                cb();
                            }
                        }
                        Err(err) if is_pty_eof(&err) => break,
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(err) => {
                            tracing::debug!(error = %err, "PTY reader stopped on error");
                            break;
                        }
                    }
                }
                if let Some(tap) = &tap {
                    tap(None);
                }
                reader_alive.store(false, Ordering::Release);
                reader_notify.notify_waiters();
                if !reader_stop.load(Ordering::Acquire) {
                    if let Some(cb) = &reader_cb {
                        cb();
                    }
                }
            }) {
                Ok(thread) => thread,
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(TerminalError::PtyIo(err.to_string()));
                }
            };

        tracing::debug!(shell = %shell, rows, cols, "Spawned terminal session");

        Ok(Self {
            shell,
            parser,
            handles: Mutex::new(PtyHandles {
                master: Some(pair.master),
                writer: Some(input),
                queued,
                child: Some(child),
                reader_thread: Some(reader_thread),
            }),
            size: Mutex::new((rows, cols)),
            resize_lock: Mutex::new(()),
            alive,
            stop_reader,
            exit_status,
            notify,
            scrollback_limit: scrollback,
        })
    }

    /// Spawns a default user shell with optional working directory and grid size.
    pub fn spawn_default(
        cwd: Option<PathBuf>,
        rows: u16,
        cols: u16,
    ) -> Result<Self, TerminalError> {
        let mut opts = TerminalSpawnOptions::default().with_size(rows, cols);
        if let Some(dir) = cwd {
            opts = opts.with_cwd(dir);
        }
        Self::spawn(opts)
    }

    /// Returns the shell command used to start this session.
    #[must_use]
    pub fn shell(&self) -> &str {
        &self.shell
    }

    /// Returns the current `(rows, cols)` dimensions.
    #[must_use]
    pub fn size(&self) -> (u16, u16) {
        *lock_unpoisoned(&self.size)
    }

    /// Returns the [`Notify`] handle signaled whenever PTY output arrives or the session exits.
    #[must_use]
    pub fn notify_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }

    /// Returns the configured maximum scrollback line count.
    #[must_use]
    pub const fn scrollback_limit(&self) -> usize {
        self.scrollback_limit
    }

    /// Enqueue one complete input event without waiting for the child to read it.
    /// Reject the whole event on backpressure, never half a bracketed paste.
    pub fn write_bytes(&self, bytes: &[u8]) -> Result<(), TerminalError> {
        const MAX_PENDING: usize = 4 * 1024 * 1024;
        let full = || {
            TerminalError::Write(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Terminal input queue full (4 MiB or 256 events)",
            ))
        };
        let handles = lock_unpoisoned(&self.handles);
        let writer = handles.writer.as_ref().ok_or(TerminalError::Closed)?;
        if bytes.len() > MAX_PENDING.saturating_sub(handles.queued.load(Ordering::Relaxed)) {
            return Err(full());
        }
        handles.queued.fetch_add(bytes.len(), Ordering::Relaxed);
        writer.try_send(bytes.to_vec()).map_err(|error| {
            handles.queued.fetch_sub(bytes.len(), Ordering::Relaxed);
            match error {
                TrySendError::Full(_) => full(),
                TrySendError::Disconnected(_) => TerminalError::Closed,
            }
        })
    }

    /// Writes a UTF-8 string to the PTY stdin.
    pub fn write_str(&self, text: &str) -> Result<(), TerminalError> {
        self.write_bytes(text.as_bytes())
    }

    /// Resizes both the underlying PTY and the `vt100` parser viewport.
    pub fn resize(&self, rows: u16, cols: u16) -> Result<(), TerminalError> {
        // Keep the PTY and parser updates ordered without nesting the two locks.
        let _resize = lock_unpoisoned(&self.resize_lock);
        let rows = rows.max(1);
        let cols = cols.max(1);

        {
            let handles = lock_unpoisoned(&self.handles);
            if let Some(master) = handles.master.as_ref() {
                master
                    .resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
                    .map_err(|e| TerminalError::Resize { rows, cols, reason: e.to_string() })?;
            }
        }

        {
            let mut parser = lock_unpoisoned(&self.parser);
            parser.set_size(rows, cols);
        }
        *lock_unpoisoned(&self.size) = (rows, cols);
        self.notify.notify_waiters();
        Ok(())
    }

    /// Adjusts the scrollback viewport offset (0 = live bottom).
    pub fn set_scrollback(&self, offset: usize) {
        let mut parser = lock_unpoisoned(&self.parser);
        parser.set_scrollback(offset);
    }

    /// Returns the active scrollback viewport offset.
    #[must_use]
    pub fn scrollback(&self) -> usize {
        let parser = lock_unpoisoned(&self.parser);
        parser.screen().scrollback()
    }

    /// Captures a styled grid snapshot without blocking on PTY reads.
    #[must_use]
    pub fn snapshot(&self) -> TerminalSnapshot {
        let parser = lock_unpoisoned(&self.parser);
        let screen = parser.screen();
        let (rows, cols) = screen.size();
        let total = usize::from(rows) * usize::from(cols);
        let mut cells = Vec::with_capacity(total);

        for row in 0..rows {
            for col in 0..cols {
                if let Some(cell) = screen.cell(row, col) {
                    let contents = cell.contents();
                    let ch = contents.chars().next().unwrap_or(' ');
                    cells.push(TerminalCell {
                        ch,
                        fg: TerminalColor::from(cell.fgcolor()),
                        bg: TerminalColor::from(cell.bgcolor()),
                        bold: cell.bold(),
                        italic: cell.italic(),
                        underline: cell.underline(),
                        inverse: cell.inverse(),
                        is_wide: cell.is_wide(),
                        is_wide_continuation: cell.is_wide_continuation(),
                    });
                } else {
                    cells.push(TerminalCell::default());
                }
            }
        }

        TerminalSnapshot {
            rows,
            cols,
            cells,
            cursor: screen.cursor_position(),
            cursor_visible: !screen.hide_cursor(),
            scrollback_offset: screen.scrollback(),
            alternate_screen: screen.alternate_screen(),
            title: screen.title().to_string(),
            alive: self.is_alive(),
            bracketed_paste: screen.bracketed_paste(),
            application_cursor: screen.application_cursor(),
            bell_count: screen.audible_bell_count(),
        }
    }

    /// Returns `true` when bracketed paste mode (`CSI ? 2004 h`) is currently active.
    #[must_use]
    pub fn bracketed_paste(&self) -> bool {
        lock_unpoisoned(&self.parser).screen().bracketed_paste()
    }

    /// Returns `true` when application cursor key mode (`DECCKM`, `CSI ? 1 h`) is active.
    #[must_use]
    pub fn application_cursor(&self) -> bool {
        lock_unpoisoned(&self.parser).screen().application_cursor()
    }

    /// Returns the current cumulative audible bell count.
    #[must_use]
    pub fn bell_count(&self) -> usize {
        lock_unpoisoned(&self.parser).screen().audible_bell_count()
    }

    /// Returns the current screen text as newline-delimited lines.
    #[must_use]
    pub fn plain_text(&self) -> String {
        self.snapshot().plain_text()
    }

    /// Checks whether the child process is still running, updating cached exit status if exited.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        if !self.alive.load(Ordering::Acquire) {
            self.poll_exit_status();
            return false;
        }
        self.poll_exit_status().is_none()
    }

    /// Returns the exit status once the child process has exited.
    #[must_use]
    pub fn exit_status(&self) -> Option<TerminalExitStatus> {
        let _ = self.poll_exit_status();
        lock_unpoisoned(&self.exit_status).clone()
    }

    /// Gracefully shuts down the terminal session, closing the PTY master, terminating the child
    /// if it does not exit within a short grace period, and reaping it.
    pub fn shutdown(&self) -> Result<Option<TerminalExitStatus>, TerminalError> {
        let (writer, master, mut child, reader_thread) = {
            let mut handles = lock_unpoisoned(&self.handles);
            (
                handles.writer.take(),
                handles.master.take(),
                handles.child.take(),
                handles.reader_thread.take(),
            )
        };

        // Close stdin writer first so shells waiting on EOF exit naturally.
        drop(writer);
        drop(master);

        let mut observed_status = None;
        if let Some(mut child_proc) = child.take() {
            let deadline = Instant::now() + SHUTDOWN_GRACE;
            loop {
                match child_proc.try_wait() {
                    Ok(Some(status)) => {
                        observed_status = Some(convert_exit_status(status));
                        break;
                    }
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            let _ = child_proc.kill();
                            match child_proc.wait() {
                                Ok(status) => {
                                    observed_status = Some(convert_exit_status(status));
                                }
                                Err(err) => {
                                    tracing::warn!(error = %err, "Failed waiting on killed terminal child");
                                }
                            }
                            break;
                        }
                        std::thread::sleep(SHUTDOWN_POLL);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "Failed polling terminal child status");
                        break;
                    }
                }
            }
        }

        if let Some(handle) = reader_thread {
            // A background job can keep the slave open after the shell exits. Give the
            // reader time to drain output, then let a blocked read finish independently.
            let deadline = Instant::now() + SHUTDOWN_GRACE;
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(SHUTDOWN_POLL);
            }
            self.stop_reader.store(true, Ordering::Release);
            if handle.is_finished() {
                let _ = handle.join();
            }
        }

        self.alive.store(false, Ordering::Release);
        if let Some(status) = observed_status.clone() {
            *lock_unpoisoned(&self.exit_status) = Some(status);
        }
        self.notify.notify_waiters();

        Ok(self.exit_status())
    }

    fn poll_exit_status(&self) -> Option<TerminalExitStatus> {
        if let Some(existing) = lock_unpoisoned(&self.exit_status).clone() {
            return Some(existing);
        }

        let mut handles = lock_unpoisoned(&self.handles);
        let child = handles.child.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => {
                let converted = convert_exit_status(status);
                *lock_unpoisoned(&self.exit_status) = Some(converted.clone());
                self.alive.store(false, Ordering::Release);
                handles.child.take();
                Some(converted)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::debug!(error = %err, "try_wait on terminal child failed");
                None
            }
        }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn convert_exit_status(status: portable_pty::ExitStatus) -> TerminalExitStatus {
    TerminalExitStatus {
        exit_code: status.exit_code(),
        signal: status.signal().map(ToString::to_string),
    }
}

fn is_pty_eof(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        // Linux PTY masters return EIO (errno 5) when the slave side closes.
        if err.raw_os_error() == Some(5) {
            return true;
        }
    }
    matches!(err.kind(), std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::BrokenPipe)
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}
