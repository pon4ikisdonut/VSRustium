//! Thread-safe ring-buffered tracing layer for the integrated OUTPUT panel.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::Layer;

/// Maximum number of log entries retained in memory for the OUTPUT panel.
const DEFAULT_MAX_LINES: usize = 2_000;
const MAX_ENTRY_BYTES: usize = 16 * 1024;
const MAX_BYTES: usize = 2 * 1024 * 1024;

fn limit(value: &mut String, bytes: usize) {
    if value.len() > bytes {
        let mut end = bytes - '…'.len_utf8();
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        value.truncate(end);
        value.push('…');
    }
    value.shrink_to_fit();
}

/// Severity level recorded in the output buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl From<&Level> for LogLevel {
    fn from(level: &Level) -> Self {
        match *level {
            Level::ERROR => Self::Error,
            Level::WARN => Self::Warn,
            Level::INFO => Self::Info,
            Level::DEBUG => Self::Debug,
            Level::TRACE => Self::Trace,
        }
    }
}

impl LogLevel {
    /// Short fixed-width label for display in the OUTPUT panel.
    pub fn as_label(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }
}

/// A single captured log line.
#[derive(Debug, Clone)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
}

impl LogEntry {
    fn bytes(&self) -> usize {
        self.timestamp.len() + self.target.len() + self.message.len()
    }

    /// Formats the entry as a single line matching VS Code's output channel style.
    pub fn format_line(&self) -> String {
        format!("{} [{}] [{}] {}", self.timestamp, self.level.as_label(), self.target, self.message)
    }
}

#[derive(Debug, Default)]
struct History {
    entries: VecDeque<Arc<LogEntry>>,
    bytes: usize,
}

/// Cloneable handle to the shared output ring buffer.
#[derive(Clone, Debug)]
pub struct LogBuffer {
    inner: Arc<Mutex<History>>,
    max_lines: usize,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_LINES)
    }
}

impl LogBuffer {
    /// Creates a new buffer retaining at most `max_lines` entries.
    pub fn new(max_lines: usize) -> Self {
        Self { inner: Arc::default(), max_lines: max_lines.max(1) }
    }

    /// Appends a log entry, evicting the oldest entry if the buffer is full.
    pub fn push(&self, mut entry: LogEntry) {
        limit(&mut entry.timestamp, 64);
        limit(&mut entry.target, 512);
        limit(&mut entry.message, MAX_ENTRY_BYTES - entry.timestamp.len() - entry.target.len());
        if let Ok(mut guard) = self.inner.lock() {
            let bytes = entry.bytes();
            while guard.entries.len() >= self.max_lines || guard.bytes + bytes > MAX_BYTES {
                let Some(old) = guard.entries.pop_front() else { break };
                guard.bytes -= old.bytes();
            }
            guard.bytes += bytes;
            guard.entries.push_back(Arc::new(entry));
        }
    }

    /// Appends a plain informational message under a given channel target.
    pub fn push_info(&self, target: impl Into<String>, message: impl Into<String>) {
        self.push(LogEntry {
            timestamp: chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
            level: LogLevel::Info,
            target: target.into(),
            message: message.into(),
        });
    }

    /// Appends an error message under a given channel target.
    pub fn push_error(&self, target: impl Into<String>, message: impl Into<String>) {
        self.push(LogEntry {
            timestamp: chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
            level: LogLevel::Error,
            target: target.into(),
            message: message.into(),
        });
    }

    /// Returns a snapshot copy of all buffered entries.
    pub fn snapshot(&self) -> Vec<Arc<LogEntry>> {
        self.inner.lock().map(|guard| guard.entries.iter().cloned().collect()).unwrap_or_default()
    }

    /// Clears all buffered entries.
    pub fn clear(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.entries.clear();
            guard.bytes = 0;
        }
    }

    /// Returns the number of entries currently buffered.
    pub fn len(&self) -> usize {
        self.inner.lock().map(|guard| guard.entries.len()).unwrap_or(0)
    }

    /// Returns whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// `tracing_subscriber::Layer` that records events into a [`LogBuffer`].
pub struct OutputLogLayer {
    buffer: LogBuffer,
}

impl OutputLogLayer {
    /// Creates a new tracing layer writing into `buffer`.
    pub fn new(buffer: LogBuffer) -> Self {
        Self { buffer }
    }
}

struct MessageVisitor {
    message: String,
    extras: Vec<String>,
}

impl MessageVisitor {
    fn new() -> Self {
        Self { message: String::new(), extras: Vec::new() }
    }

    fn finish(self) -> String {
        if self.extras.is_empty() {
            self.message
        } else if self.message.is_empty() {
            self.extras.join(" ")
        } else {
            format!("{} {}", self.message, self.extras.join(" "))
        }
    }
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.extras.push(format!("{}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_owned();
        } else {
            self.extras.push(format!("{}={value}", field.name()));
        }
    }
}

impl<S: Subscriber> Layer<S> for OutputLogLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let metadata = event.metadata();
        let mut visitor = MessageVisitor::new();
        event.record(&mut visitor);

        self.buffer.push(LogEntry {
            timestamp: chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
            level: LogLevel::from(metadata.level()),
            target: metadata.target().to_owned(),
            message: visitor.finish(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_evicts_oldest() {
        let buf = LogBuffer::new(16);
        for i in 0..25 {
            buf.push_info("test", format!("msg-{i}"));
        }
        let entries = buf.snapshot();
        assert_eq!(entries.len(), 16);
        assert_eq!(entries[0].message, "msg-9");
        assert_eq!(entries[15].message, "msg-24");
    }

    #[test]
    fn bounded_unicode_snapshots_share_entries_and_evict_by_bytes() {
        let buf = LogBuffer::default();
        for _ in 0..(MAX_BYTES / MAX_ENTRY_BYTES + 1) {
            buf.push_info("界".repeat(600), "猫".repeat(MAX_ENTRY_BYTES));
        }
        let first = buf.snapshot();
        assert_eq!(first.len(), MAX_BYTES / MAX_ENTRY_BYTES);
        assert!(first.iter().all(|e| e.bytes() <= MAX_ENTRY_BYTES && e.message.ends_with('…')));
        assert!(Arc::ptr_eq(&first[0], &buf.snapshot()[0]));
        buf.clear();
        assert_eq!(buf.inner.lock().unwrap().bytes, 0);
        assert!(!first.is_empty());
    }

    #[test]
    fn clear_empties_buffer() {
        let buf = LogBuffer::default();
        buf.push_info("app", "started");
        assert!(!buf.is_empty());
        buf.clear();
        assert!(buf.is_empty());
    }
}
