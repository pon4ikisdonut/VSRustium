use crate::error::{Result, WorkspaceError};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// High-level filesystem event category delivered by [`WorkspaceWatcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatchEventKind {
    Created,
    Modified,
    Removed,
    Renamed,
    Other,
}

/// A debounced filesystem change notification for a single path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    pub path: PathBuf,
    pub kind: WatchEventKind,
}

/// Debounced recursive filesystem watcher backed by `notify`.
///
/// Errors from the OS watcher backend are logged via `tracing::warn!` instead of panicking, so the
/// editor continues functioning gracefully on constrained filesystems or virtual mounts.
pub struct WorkspaceWatcher {
    watcher: Option<RecommendedWatcher>,
    shutdown: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<Vec<WatchEvent>>>,
}

impl WorkspaceWatcher {
    /// Start watching `root` recursively with the given debounce window.
    pub fn start(root: &Path, debounce: Duration) -> Result<Self> {
        Self::start_many(&[root], debounce)
    }

    /// Feed all workspace folders into one debounced event stream.
    pub fn start_many(roots: &[&Path], debounce: Duration) -> Result<Self> {
        let (raw_tx, raw_rx) = std_mpsc::channel::<notify::Result<Event>>();
        let (out_tx, out_rx) = mpsc::channel::<Vec<WatchEvent>>(64);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_worker = Arc::clone(&shutdown);

        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let _ = raw_tx.send(res);
        })
        .map_err(WorkspaceError::Watcher)?;

        let mut event_roots = Vec::new();
        for root in roots {
            let root = std::path::absolute(root).map_err(WorkspaceError::Io)?;
            watcher.watch(&root, RecursiveMode::Recursive).map_err(WorkspaceError::Watcher)?;
            // Backends such as macOS FSEvents can report the resolved root.
            if let Ok(canonical) = root.canonicalize() {
                if canonical != root {
                    event_roots.push(canonical);
                }
            }
            event_roots.push(root);
        }

        std::thread::Builder::new()
            .name("vsr-fs-watcher".to_owned())
            .spawn(move || {
                debounce_loop(raw_rx, out_tx, shutdown_worker, debounce, &event_roots);
            })
            .map_err(WorkspaceError::Io)?;

        Ok(Self { watcher: Some(watcher), shutdown, rx: Some(out_rx) })
    }

    /// Receive the next debounced batch of filesystem events.
    pub async fn recv(&mut self) -> Option<Vec<WatchEvent>> {
        self.rx.as_mut()?.recv().await
    }

    /// Non-blocking poll for the next debounced event batch.
    pub fn try_recv(&mut self) -> std::result::Result<Vec<WatchEvent>, mpsc::error::TryRecvError> {
        match self.rx.as_mut() {
            Some(rx) => rx.try_recv(),
            None => Err(mpsc::error::TryRecvError::Disconnected),
        }
    }

    /// Split out the underlying Tokio receiver if a consumer task needs ownership of it while
    /// keeping the [`WorkspaceWatcherHandle`] alive.
    pub fn into_parts(
        mut self,
    ) -> (WorkspaceWatcherHandle, Option<mpsc::Receiver<Vec<WatchEvent>>>) {
        let handle = WorkspaceWatcherHandle {
            _watcher: self.watcher.take(),
            shutdown: Arc::clone(&self.shutdown),
        };
        let rx = self.rx.take();
        (handle, rx)
    }
}

impl Drop for WorkspaceWatcher {
    fn drop(&mut self) {
        if self.watcher.is_some() {
            self.shutdown.store(true, Ordering::Relaxed);
        }
    }
}

/// Keeps the OS watcher and debounce thread alive while a receiver is consumed elsewhere.
pub struct WorkspaceWatcherHandle {
    _watcher: Option<RecommendedWatcher>,
    shutdown: Arc<AtomicBool>,
}

impl Drop for WorkspaceWatcherHandle {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
    }
}

fn map_event_kind(kind: EventKind) -> WatchEventKind {
    match kind {
        EventKind::Create(_) => WatchEventKind::Created,
        EventKind::Modify(notify::event::ModifyKind::Name(_)) => WatchEventKind::Renamed,
        EventKind::Modify(_) => WatchEventKind::Modified,
        EventKind::Remove(_) => WatchEventKind::Removed,
        _ => WatchEventKind::Other,
    }
}

/// Returns `true` for high-churn internal directories (`.git/objects`, `.git/index.lock`,
/// `target/`, `node_modules/`) that should be filtered out of debounced watcher notifications.
/// Pass a path relative to its watched root.
pub fn should_ignore_watch_path(path: &Path) -> bool {
    let mut prev_was_git = false;
    for comp in path.components() {
        let Component::Normal(os_name) = comp else {
            prev_was_git = false;
            continue;
        };
        let Some(name) = os_name.to_str() else {
            prev_was_git = false;
            continue;
        };
        if prev_was_git && matches!(name, "objects" | "index.lock" | "logs") {
            return true;
        }
        if matches!(name, "target" | "node_modules") {
            return true;
        }
        prev_was_git = name == ".git";
    }
    false
}

fn debounce_loop(
    raw_rx: std_mpsc::Receiver<notify::Result<Event>>,
    out_tx: mpsc::Sender<Vec<WatchEvent>>,
    shutdown: Arc<AtomicBool>,
    debounce: Duration,
    roots: &[PathBuf],
) {
    let mut pending: HashMap<PathBuf, WatchEventKind> = HashMap::new();
    let mut deadline: Option<Instant> = None;
    let poll_interval = Duration::from_millis(25);

    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }

        let wait = deadline
            .map(|d| d.saturating_duration_since(Instant::now()).min(poll_interval))
            .unwrap_or(poll_interval);

        match raw_rx.recv_timeout(wait) {
            Ok(Ok(event)) => {
                // Skip pure read/close-nowrite access events so reading files never triggers reloads.
                if matches!(event.kind, EventKind::Access(_)) {
                    continue;
                }
                let kind = map_event_kind(event.kind);
                let mut inserted_any = false;
                for path in event.paths {
                    let relative = roots
                        .iter()
                        .filter_map(|root| path.strip_prefix(root).ok())
                        .min_by_key(|relative| relative.as_os_str().len());
                    if relative.is_some_and(should_ignore_watch_path) {
                        continue;
                    }
                    inserted_any = true;
                    pending
                        .entry(path)
                        .and_modify(|existing| {
                            if kind != WatchEventKind::Other {
                                *existing = kind;
                            }
                        })
                        .or_insert(kind);
                }
                if inserted_any && deadline.is_none() {
                    deadline = Some(Instant::now() + debounce);
                }
            }
            Ok(Err(err)) => {
                tracing::warn!("workspace watcher error (continuing): {err}");
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if let Some(d) = deadline {
            if Instant::now() >= d && !pending.is_empty() {
                let batch: Vec<WatchEvent> =
                    pending.drain().map(|(path, kind)| WatchEvent { path, kind }).collect();
                deadline = None;
                if out_tx.blocking_send(batch).is_err() {
                    break;
                }
            }
        }
    }
}
