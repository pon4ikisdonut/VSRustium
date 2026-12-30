//! A single readiness interval for an explicitly reviewed local dependency.
//! The parent is the only PTY. Terminal echo cannot satisfy the matcher.
use super::Task;
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::{io::AsyncReadExt, process::ChildStdout, runtime::Runtime, sync::watch};

mod process;
#[cfg(test)]
mod tests;
use process::Process;
pub(super) const SUPPORTED: bool = process::SUPPORTED;
const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_LINE: usize = 8192;

#[derive(Clone, Debug)]
pub(super) struct Matcher {
    begin: String,
    end: String,
    active: bool,
}

impl Matcher {
    pub(super) fn parse(value: &Value) -> Result<Self, String> {
        let invalid = "Background tasks require one problemMatcher with pattern.regexp \"(?!)\" and background beginsPattern/endsPattern.";
        let object = value.as_object().ok_or(invalid)?;
        // (?!) never matches a diagnostic. Do not silently drop a real
        // problem pattern, a base matcher, or per-file watching semantics.
        if object.keys().any(|k| !matches!(k.as_str(), "owner" | "pattern" | "background"))
            || object.get("owner").is_some_and(|v| {
                !v.as_str().is_some_and(|owner| {
                    !owner.is_empty() && owner.len() <= 128 && !owner.contains(char::is_control)
                })
            })
            || value["pattern"] != serde_json::json!({"regexp":"(?!)"})
        {
            return Err(invalid.into());
        }
        let monitor = value["background"].as_object().ok_or(invalid)?;
        if monitor
            .keys()
            .any(|k| !matches!(k.as_str(), "beginsPattern" | "endsPattern" | "activeOnStart"))
        {
            return Err(invalid.into());
        }
        let marker = |key: &str| {
            let raw = monitor.get(key)?.as_str()?;
            let literal = raw.strip_prefix('^')?.strip_suffix('$')?;
            (literal.len() <= 128
                && !literal.is_empty()
                && literal.trim() == literal
                && literal.chars().all(|c| c.is_alphanumeric() || " _-:".contains(c)))
            .then(|| literal.to_owned())
        };
        let invalid_marker = "Background markers must be distinct ^literal$ lines (letters, digits, spaces, colon, underscore or hyphen, up to 128 bytes).";
        let begin = marker("beginsPattern").ok_or(invalid_marker)?;
        let end = marker("endsPattern").ok_or(invalid_marker)?;
        if begin == end {
            return Err(invalid_marker.into());
        }
        let active = match monitor.get("activeOnStart") {
            Some(v) => v.as_bool().ok_or("Background activeOnStart must be a boolean.")?,
            None => false,
        };
        Ok(Self { begin, end, active })
    }

    pub(super) fn review(&self, ui: &mut egui::Ui) {
        ui.label(format!("Exact stdout lines · start {:?} · ready {:?}", self.begin, self.end));
        if self.active {
            ui.label("Active on start. Only the ready line is required.");
        }
        ui.weak("Step 1 has no terminal. Input is closed and stderr discarded. Keep stdout open (8 KiB per line, 2 MiB total). A restart, an exit or exceeding a limit stops the plan.");
    }
}

struct Lines {
    matcher: Matcher,
    pending: Vec<u8>,
    remaining: usize,
    ready: bool,
}

impl Lines {
    fn new(matcher: Matcher) -> Self {
        Self { matcher, pending: Vec::new(), remaining: MAX_BYTES, ready: false }
    }

    fn push(&mut self, data: &[u8]) -> Result<(), &'static str> {
        self.remaining = self.remaining.checked_sub(data.len()).ok_or("stdout exceeded 2 MiB")?;
        for part in data.split_inclusive(|&c| c == b'\n') {
            if self.pending.len() + part.len() > MAX_LINE {
                return Err("stdout line exceeded 8 KiB");
            }
            self.pending.extend_from_slice(part);
            let Some(line) = self.pending.strip_suffix(b"\n") else { continue };
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line == self.matcher.begin.as_bytes() {
                if self.ready {
                    return Err("a second background cycle started");
                }
                self.matcher.active = true;
            } else if self.matcher.active && line == self.matcher.end.as_bytes() {
                self.ready = true;
            }
            self.pending.clear();
        }
        Ok(())
    }
}

pub(super) struct Watch {
    process: Arc<Process>,
    reader: tokio::task::JoinHandle<()>,
    status: watch::Receiver<Result<bool, &'static str>>,
}

impl Watch {
    pub(super) fn start(runtime: &Runtime, task: &Task, matcher: &Matcher) -> Result<Self, String> {
        Self::with_timeout(runtime, task, matcher, TIMEOUT)
    }

    fn with_timeout(
        runtime: &Runtime,
        task: &Task,
        matcher: &Matcher,
        timeout: Duration,
    ) -> Result<Self, String> {
        let (process, pipe) = Process::start(runtime, task)?;
        let process = Arc::new(process);
        let (tx, status) = watch::channel(Ok(false));
        let child = process.clone();
        let lines = Lines::new(matcher.clone());
        let deadline = tokio::time::Instant::now() + timeout;
        let reader = runtime.spawn(async move {
            // A descendant might keep stdout open after the leader exits.
            // Enforce cleanup even while a native dialog blocks UI polling.
            let exited = async {
                loop {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    if !matches!(child.running(), Ok(true)) {
                        return "process exited or cannot be monitored";
                    }
                }
            };
            let reason = tokio::select! {
                reason = read(pipe, lines, &tx, deadline) => reason,
                reason = exited => reason,
            };
            let _ = tx.send(Err(reason));
            child.stop();
        });
        Ok(Self { process, reader, status })
    }

    pub(super) fn ready(&self) -> Result<bool, String> {
        let ready =
            (*self.status.borrow()).map_err(|why| format!("Background task stopped: {why}."))?;
        if self.reader.is_finished() || !self.process.running()? {
            return Err("Background task exited before the plan finished.".into());
        }
        Ok(ready)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.reader.abort();
        self.process.stop();
    }
}

async fn read(
    mut pipe: ChildStdout,
    mut lines: Lines,
    tx: &watch::Sender<Result<bool, &'static str>>,
    deadline: tokio::time::Instant,
) -> &'static str {
    let mut buffer = [0; 8192];
    loop {
        let read = pipe.read(&mut buffer);
        let result = if lines.ready {
            read.await
        } else {
            match tokio::time::timeout_at(deadline, read).await {
                Ok(result) if tokio::time::Instant::now() < deadline => result,
                _ => return "timed out waiting for readiness",
            }
        };
        let n = match result {
            Ok(0) => return "stdout closed",
            Ok(n) => n,
            Err(_) => return "cannot read stdout",
        };
        let ready = lines.ready;
        if let Err(message) = lines.push(&buffer[..n]) {
            return message;
        }
        if !ready && lines.ready && tx.send(Ok(true)).is_err() {
            return "cancelled";
        }
    }
}
