use std::fmt;
use std::io::Read;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
mod find;
mod input;
#[cfg(test)]
mod links;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod task_group;
pub use find::TerminalFind;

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
    /// Only user-created local shells opt into links rooted at the launch cwd.
    pub local_file_links: bool,
    /// Stop the task's attached process group on exit or cancellation.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub managed_task_group: bool,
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
            local_file_links: false,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            managed_task_group: false,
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
    /// Changes on output or resize. Scrolling also requires comparing the offset.
    pub revision: u64,
    first_continued: bool,
    // Whether each row wraps, and whether the rendered scalar cells represent
    // all its text (the renderer currently elides combining marks).
    link_rows: Vec<(bool, bool)>,
    /// Cursor `(row, col)` zero-based coordinates.
    pub cursor: (u16, u16),
    pub cursor_visible: bool,
    /// Total scrollback offset currently applied to the view (0 = live bottom).
    pub scrollback_offset: usize,
    /// Whether the alternate screen buffer (e.g. vim, less, htop) is active.
    pub alternate_screen: bool,
    /// Current terminal title set via OSC 0/2 sequences.
    pub title: String,
    /// Whether the process and its PTY can still accept terminal input.
    pub alive: bool,
    bracketed_paste: bool,
    application_cursor: bool,
    bell_count: usize,
}

impl TerminalSnapshot {
    /// The complete visible logical line containing this row. Never expose a
    /// suffix of a clipped path as a separate link.
    #[must_use]
    pub fn logical_rows(&self, row: u16) -> Option<std::ops::Range<u16>> {
        if self.alternate_screen || row >= self.rows {
            return None;
        }
        let mut start = row;
        while start > 0 && self.link_rows[usize::from(start - 1)].0 {
            start -= 1;
        }
        if start == 0 && self.first_continued {
            return None;
        }
        for end in start..self.rows {
            let (wrapped, exact) = self.link_rows[usize::from(end)];
            if !exact {
                return None;
            }
            if !wrapped {
                return Some(start..end + 1);
            }
        }
        None
    }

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
    child: Option<Box<dyn Child + Send + Sync>>,
    reader_thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct TerminalEvents {
    title: String,
    bells: usize,
}

// Keep terminal metadata local. Never act on clipboard or resize
// requests embedded in process output.
impl vt100::Callbacks for TerminalEvents {
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.bells = self.bells.saturating_add(1);
    }

    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        if let Ok(value) = std::str::from_utf8(title) {
            self.title = value.chars().take(1024).collect();
        }
    }
}

fn dimension(size: u16) -> NonZeroU16 {
    NonZeroU16::new(size).unwrap_or(NonZeroU16::MIN)
}

struct Screen {
    parser: vt100::Parser<TerminalEvents>,
    revision: u64,
}

impl Screen {
    fn new(rows: u16, cols: u16, history: usize) -> Self {
        let parser = vt100::Parser::new_with_callbacks(
            dimension(rows),
            dimension(cols),
            history,
            TerminalEvents::default(),
        );
        Self { parser, revision: 0 }
    }
}

/// An active integrated terminal session backed by a real PTY and a `vt100` parser.
pub struct TerminalSession {
    shell: String,
    link_root: Option<PathBuf>,
    parser: Arc<Mutex<Screen>>,
    handles: Mutex<PtyHandles>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    task_group: Option<task_group::Group>,
    input: Arc<input::Queue>,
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
        // portable-pty's Unix writer sends a newline and EOF on drop. Closing a
        // terminal must never press Enter on a partial command or a prompt.
        // Duplicate the live master with close-on-exec and close it silently.
        #[cfg(unix)]
        let writer = {
            let fd = pair
                .master
                .as_raw_fd()
                .ok_or_else(|| TerminalError::PtyIo("missing PTY master descriptor".into()))?;
            filedescriptor::FileDescriptor::dup(&fd)
                .map_err(|e| TerminalError::PtyIo(e.to_string()))?
        };
        #[cfg(not(unix))]
        let writer = pair.master.take_writer().map_err(|e| TerminalError::PtyIo(e.to_string()))?;
        let writer = Arc::new(Mutex::new(writer));
        #[cfg(windows)]
        let mut initial_cursor = conpty::initial_cursor(&writer);

        // A blocked write may outlive the session. Never join it on the UI thread.
        let (input, _) = input::Queue::spawn(writer)?;
        let reader_input = Arc::clone(&input);

        let parser = Arc::new(Mutex::new(Screen::new(rows, cols, scrollback)));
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
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let task_group =
            if opts.managed_task_group { task_group::Group::capture(child.as_ref()) } else { None };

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
                                guard.parser.process(&buf[..n]);
                                guard.revision = guard.revision.wrapping_add(1);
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
                reader_input.close();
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
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    if let Some(group) = task_group {
                        group.before_wait(true);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(TerminalError::PtyIo(err.to_string()));
                }
            };

        tracing::debug!(shell = %shell, rows, cols, "Spawned terminal session");

        Ok(Self {
            shell,
            link_root: if opts.local_file_links { opts.cwd } else { None },
            parser,
            input,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            task_group,
            handles: Mutex::new(PtyHandles {
                master: Some(pair.master),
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
        self.input.send(bytes)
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
            let mut guard = lock_unpoisoned(&self.parser);
            guard.parser.set_size(dimension(rows), dimension(cols));
            guard.revision = guard.revision.wrapping_add(1);
        }
        *lock_unpoisoned(&self.size) = (rows, cols);
        self.notify.notify_waiters();
        Ok(())
    }

    /// Adjusts the scrollback viewport offset (0 = live bottom).
    pub fn set_scrollback(&self, offset: usize) {
        lock_unpoisoned(&self.parser).parser.screen_mut().set_scrollback(offset);
    }

    /// Returns the active scrollback viewport offset.
    #[must_use]
    pub fn scrollback(&self) -> usize {
        lock_unpoisoned(&self.parser).parser.screen().scrollback()
    }

    /// Full-screen applications normally own terminal control keys.
    #[must_use]
    pub fn alternate_screen(&self) -> bool {
        lock_unpoisoned(&self.parser).parser.screen().alternate_screen()
    }

    /// The explicitly approved local launch directory, never inferred from output.
    #[must_use]
    pub fn link_root(&self) -> Option<&Path> {
        self.link_root.as_deref()
    }

    /// Captures a styled grid snapshot without blocking on PTY reads.
    #[must_use]
    pub fn snapshot(&self) -> TerminalSnapshot {
        self.snapshot_with_find(None)
    }

    /// Scan a bounded part of the history and capture the matching viewport
    /// under the same lock, so incoming output cannot move the highlights.
    #[must_use]
    pub fn snapshot_with_find(&self, find: Option<&mut TerminalFind>) -> TerminalSnapshot {
        let mut guard = lock_unpoisoned(&self.parser);
        if let Some(find) = find {
            find.update(&mut guard);
        }
        let interactive = self.poll_exit_status().is_none() && self.alive.load(Ordering::Acquire);
        Self::capture(&mut guard, interactive, self.scrollback_limit)
    }

    fn capture(guard: &mut Screen, alive: bool, history_limit: usize) -> TerminalSnapshot {
        let grid = guard.parser.screen_mut();
        let saved = grid.scrollback();
        let first_continued = if saved < grid.scrollback_len() {
            grid.set_scrollback(saved + 1);
            let continued = grid.row_wrapped(0);
            grid.set_scrollback(saved);
            continued
        } else {
            // An earlier part of the oldest line may already have expired.
            saved == history_limit
        };
        let screen = guard.parser.screen();
        let (rows, cols) = screen.size();
        let (rows, cols) = (rows.get(), cols.get());
        let total = usize::from(rows) * usize::from(cols);
        let mut cells = Vec::with_capacity(total);
        let mut link_rows = Vec::with_capacity(usize::from(rows));

        for row in 0..rows {
            let mut exact = true;
            for col in 0..cols {
                if let Some(cell) = screen.cell(row, col) {
                    let contents = cell.contents();
                    let mut chars = contents.chars();
                    let ch = chars.next().unwrap_or(' ');
                    exact &= chars.next().is_none();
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
            link_rows.push((screen.row_wrapped(row), exact));
        }

        TerminalSnapshot {
            rows,
            cols,
            cells,
            revision: guard.revision,
            first_continued,
            link_rows,
            cursor: screen.cursor_position(),
            cursor_visible: !screen.hide_cursor(),
            scrollback_offset: screen.scrollback(),
            alternate_screen: screen.alternate_screen(),
            title: guard.parser.callbacks().title.clone(),
            alive,
            bracketed_paste: screen.bracketed_paste(),
            application_cursor: screen.application_cursor(),
            bell_count: guard.parser.callbacks().bells,
        }
    }

    /// Returns `true` when bracketed paste mode (`CSI ? 2004 h`) is currently active.
    #[must_use]
    pub fn bracketed_paste(&self) -> bool {
        lock_unpoisoned(&self.parser).parser.screen().bracketed_paste()
    }

    /// Returns `true` when application cursor key mode (`DECCKM`, `CSI ? 1 h`) is active.
    #[must_use]
    pub fn application_cursor(&self) -> bool {
        lock_unpoisoned(&self.parser).parser.screen().application_cursor()
    }

    /// Returns the current cumulative audible bell count.
    #[must_use]
    pub fn bell_count(&self) -> usize {
        lock_unpoisoned(&self.parser).parser.callbacks().bells
    }

    /// Returns the current screen text as newline-delimited lines.
    #[must_use]
    pub fn plain_text(&self) -> String {
        self.snapshot().plain_text()
    }

    /// Check the child itself. A process can redirect all three streams and
    /// continue running after the PTY reader receives EOF.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.poll_exit_status().is_none() && lock_unpoisoned(&self.handles).child.is_some()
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
        self.input.close();
        let (master, mut child, reader_thread) = {
            let mut handles = lock_unpoisoned(&self.handles);
            (handles.master.take(), handles.child.take(), handles.reader_thread.take())
        };

        drop(master);

        let mut observed_status = None;
        if let Some(mut child_proc) = child.take() {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(group) = self.task_group {
                group.before_wait(true);
            }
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
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if self.task_group.is_some_and(|group| !group.before_wait(false)) {
            return None;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let converted = convert_exit_status(status);
                self.input.close();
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
