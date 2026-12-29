//! Manual, single-root workspace symbol search. Only the user's chosen
//! location can read a file, through the same bounded loader as Peek.
use super::{key, Loaded, LspSession, Target, Version};
use crate::state::{TabContent, VsrAppState};
use crate::ui::review::text;
use egui::Context;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, Semaphore};
use vsr_core::{LanguageId, NotificationLevel};
use vsr_lsp::{client::symbols::Report, LspError};

const WAIT: Duration = Duration::from_millis(220);
const LIMIT: Duration = Duration::from_secs(6);
const STALE: &str = "The target changed. Search again.";
const INVALID: &str = "Cannot open this location. Check the file, links and UTF-16 range.";

pub(crate) struct Row {
    pub(crate) label: String,
    pub(crate) detail: String,
    target: Target,
}

struct Results {
    rows: Vec<Row>,
    incomplete: bool,
}

struct Query {
    _cancel: oneshot::Sender<()>,
    rx: oneshot::Receiver<Result<Results, &'static str>>,
}

pub(crate) struct Picker {
    pub(crate) session: LspSession,
    source: PathBuf,
    version: Version,
    root: PathBuf,
    expected: HashMap<PathBuf, Version>,
    due: Option<Instant>,
    pending: Option<Query>,
    opening: Option<oneshot::Receiver<Result<Loaded, &'static str>>>,
    deadline: Instant,
    gate: Arc<Semaphore>,
    pub(crate) input: String,
    pub(crate) id: egui::Id,
    pub(crate) focus: bool,
    pub(crate) scope: String,
    pub(crate) status: &'static str,
    pub(crate) rows: Vec<Row>,
    pub(crate) selected: usize,
    pub(crate) reset_scroll: bool,
}

fn owner<'a>(path: &Path, roots: &'a [(PathBuf, String)]) -> Option<&'a PathBuf> {
    roots
        .iter()
        .map(|(root, _)| root)
        .filter(|root| path.starts_with(root))
        .max_by_key(|r| r.components().count())
}

fn rows(
    report: Report,
    root: PathBuf,
    folders: Vec<(PathBuf, String)>,
    language: LanguageId,
) -> Results {
    let folders: Vec<_> = folders.into_iter().map(|(p, name)| (key(&p), name)).collect();
    let roots = [(key(&root), String::new())];
    let mut seen = HashSet::new();
    let count = report.entries.len();
    let rows: Vec<_> = report
        .entries
        .into_iter()
        .filter_map(|symbol| {
            let uri = &symbol.location.uri;
            let (_, path) = uri.strip_prefix("file://")?.split_once('/')?;
            let lower = path.to_ascii_lowercase();
            if lower.contains("%2f")
                || lower.contains("%5c")
                || lower
                    .split('/')
                    .any(|s| matches!(s.replace("%2e", ".").as_str(), "" | "." | ".."))
            {
                return None;
            }
            let target = Target::from_location(symbol.location, &roots, false)?;
            // Device names must never reach even a Windows metadata probe.
            #[cfg(windows)]
            if target.path.components().any(|component| match component {
                std::path::Component::Normal(name) => {
                    !name.to_str().is_some_and(crate::state::rename::valid_name)
                }
                _ => false,
            }) {
                return None;
            }
            if owner(&target.path, &folders) != Some(&roots[0].0)
                || target.path.components().count() > 128
                || LanguageId::from_path(&target.path) != language
                || !seen.insert((target.path.clone(), target.range.start, symbol.name.clone()))
            {
                return None;
            }
            let detail = format!(
                "{} · Ln {}, Col {}",
                text(&target.label),
                target.range.start.line + 1,
                target.range.start.character + 1
            );
            Some(Row { label: text(&symbol.name).into_owned(), detail, target })
        })
        .take(128)
        .collect();
    Results { incomplete: report.incomplete || rows.len() < count, rows }
}

// Check ancestors including the root's parents. A previously open buffer
// still needs this check if the backing path was redirected during search.
fn regular(path: &Path) -> bool {
    path.ancestors().filter(|p| p.is_absolute()).collect::<Vec<_>>().into_iter().rev().all(|p| {
        p.symlink_metadata().is_ok_and(|m| vsr_workspace::snapshot::regular_metadata(&m, p != path))
    }) && path.canonicalize().is_ok_and(|p| key(&p) == path)
}

impl VsrAppState {
    pub(crate) fn show_workspace_symbols(&mut self) {
        self.workspace_symbols = None;
        if let Err(message) = self.start_symbol_picker() {
            self.toast(NotificationLevel::Info, message);
        }
    }

    fn start_symbol_picker(&mut self) -> Result<(), &'static str> {
        const FILE: &str = "Open a local text file inside a workspace folder first.";
        let tab = self.active_tab.ok_or(FILE)?;
        let doc = self.active_doc().ok_or(FILE)?;
        let path = doc.path.clone().ok_or(FILE)?;
        let root = owner(&path, &self.folders).ok_or(FILE)?.clone();
        let session = self.lsp_host.symbol_source(self, &path, doc.language)
            .ok_or("Workspace symbols require an approved, running local UTF-16 server with workspace symbol support.")?;
        let version = (doc.id, doc.version);
        let wire = i32::try_from(doc.version).map_err(|_| FILE)?;
        let Some(TabContent::Editor(doc)) =
            self.tabs.iter_mut().find(|t| t.id == tab).map(|t| &mut t.content)
        else {
            return Err(FILE);
        };
        if doc.has_journal() {
            let changes = crate::lsp_host::journal_to_wire(doc.take_journal());
            self.lsp_host.did_change_lazy(&path, doc.language, wire, changes, || doc.buffer.text());
        }
        self.hover_popup = None;
        self.completion_popup = Default::default();
        self.signature_help = None;
        let now = Instant::now();
        let scope = format!(
            "{} · {}",
            session.language.display_name(),
            text(&key(&root).to_string_lossy())
        );
        self.workspace_symbols = Some(Picker {
            source: path,
            root,
            session,
            version,
            expected: HashMap::new(),
            pending: None,
            opening: None,
            deadline: now,
            due: None,
            gate: Arc::new(Semaphore::new(1)),
            input: String::new(),
            id: egui::Id::new(("workspace-symbol", now)),
            focus: true,
            scope,
            rows: Vec::new(),
            selected: 0,
            reset_scroll: true,
            status: "Type a symbol name to search this folder.",
        });
        Ok(())
    }
}

impl Picker {
    pub(crate) fn current(&self, state: &VsrAppState) -> bool {
        state.active_doc().is_some_and(|doc| {
            (doc.id, doc.version) == self.version
                && doc.language == self.session.language
                && doc.path.as_ref() == Some(&self.source)
                && !doc.has_journal()
        }) && owner(&self.source, &state.folders) == Some(&self.root)
            && state.lsp_host.symbol_source(state, &self.source, self.session.language).is_some()
            && state.lsp_host.definition_current(&self.session, &self.source)
    }

    pub(crate) fn changed(&mut self) {
        self.pending = None;
        self.opening = None;
        self.rows.clear();
        self.expected.clear();
        self.selected = 0;
        self.reset_scroll = true;
        self.due = None;
        self.status = if self.input.trim().is_empty() {
            "Type a symbol name to search this folder."
        } else if text(&self.input) != self.input.as_str() {
            "Remove hidden characters from the search."
        } else {
            self.due = Some(Instant::now() + WAIT);
            "Searching…"
        };
    }

    fn search(&mut self, state: &VsrAppState, ctx: &Context) {
        let host = &state.lsp_host;
        let lang = self.session.language;
        let Some(client) = host.document_client(&self.source, lang) else { return };
        self.expected = state
            .tabs
            .iter()
            .filter_map(|tab| {
                let TabContent::Editor(doc) = &tab.content else { return None };
                Some((key(doc.path.as_deref()?), (doc.id, doc.version)))
            })
            .collect();
        let root = self.root.clone();
        let folders = state.folders.clone();
        let query = self.input.clone();
        let (cancel, stopped) = oneshot::channel();
        let (tx, rx) = oneshot::channel();
        self.pending = Some(Query { _cancel: cancel, rx });
        self.deadline = Instant::now() + LIMIT;
        let ctx = ctx.clone();
        host.after_notifications(async move {
            if tx.is_closed() {
                return None;
            }
            let response = match client.workspace_symbols(&query, stopped).await {
                Ok(report) => Ok(rows(report, root, folders, lang)),
                Err(LspError::Timeout(_)) => Err("Symbol search timed out. Refine the query."),
                Err(LspError::FrameTooLarge { .. }) => Err("Too many results. Refine the query."),
                Err(_) => Err("The language server could not return symbols."),
            };
            if tx.send(response).is_ok() {
                ctx.request_repaint();
            }
            None
        });
    }

    fn target_current(&self, state: &VsrAppState, path: &Path) -> bool {
        let expected = self.expected.get(path).copied();
        match state.definition_tab(path) {
            Some((_, doc)) => {
                expected == Some((doc.id, doc.version))
                    && !doc.has_journal()
                    && doc.language == self.session.language
                    && doc
                        .path
                        .as_deref()
                        .is_some_and(|p| state.lsp_host.definition_current(&self.session, p))
            }
            None => expected.is_none(),
        }
    }

    pub(crate) fn open(&mut self, state: &VsrAppState, ctx: &Context, index: usize) {
        if self.opening.is_some() || !self.current(state) {
            return;
        }
        let Some(row) = self.rows.get(index) else { return };
        let target = row.target.clone();
        if !self.target_current(state, &target.path) {
            self.status = STALE;
            return;
        }
        let memory =
            state.definition_tab(&target.path).map(|(_, doc)| (doc.buffer.clone(), doc.is_dirty()));
        self.selected = index;
        self.status = "Checking location…";
        self.deadline = Instant::now() + LIMIT;
        let (mut tx, rx) = oneshot::channel();
        self.opening = Some(rx);
        let gate = Arc::clone(&self.gate);
        let ctx = ctx.clone();
        state.runtime.spawn(async move {
            let permit = tokio::select! {
                biased;
                _ = tx.closed() => return,
                permit = gate.acquire_owned() => permit,
            };
            let result = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                if !regular(&target.path) {
                    return Err(INVALID);
                }
                let loaded = target.load(memory, None, true).map_err(|_| INVALID)?;
                if !regular(&target.path) {
                    return Err(INVALID);
                }
                Ok(loaded)
            })
            .await
            .unwrap_or(Err(INVALID));
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub(crate) fn opening(&self) -> bool {
        self.opening.is_some()
    }

    // Poll only after this frame's input. Even a ready result must yield to
    // Escape or to an edit of the query in the same frame.
    pub(crate) fn poll(&mut self, state: &mut VsrAppState, ctx: &Context) -> bool {
        if let Some(due) = self.due {
            let left = due.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.due = None;
                self.search(state, ctx);
            } else {
                ctx.request_repaint_after(left);
            }
        }
        if self.pending.is_some() || self.opening.is_some() {
            let left = self.deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.pending = None;
                self.opening = None;
                self.status = "Workspace symbol operation timed out.";
                return false;
            }
            ctx.request_repaint_after(left);
        }
        if let Some(mut pending) = self.pending.take() {
            match pending.rx.try_recv() {
                Ok(Ok(result)) => {
                    self.rows = result.rows;
                    self.status = if self.rows.is_empty() && result.incomplete {
                        "No usable symbols in this folder for the current language."
                    } else if self.rows.is_empty() {
                        "No matching symbols in this folder."
                    } else if result.incomplete {
                        "Some server results were filtered or exceeded the limit."
                    } else {
                        ""
                    };
                }
                Ok(Err(message)) => self.status = message,
                Err(oneshot::error::TryRecvError::Empty) => self.pending = Some(pending),
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.status = "Symbol request interrupted."
                }
            }
        }
        if let Some(mut opening) = self.opening.take() {
            let path = &self.rows[self.selected].target.path;
            if !self.target_current(state, path) {
                self.status = STALE;
                return false;
            }
            match opening.try_recv() {
                Ok(Ok(Loaded::Jump(pos, file))) => {
                    let origin = state.active_tab;
                    if let Some((canonical, bytes, snapshot)) = file {
                        // register_file infers the language from the filename. A different
                        // language or route must never start another server here.
                        if key(&canonical) != *path
                            || LanguageId::from_path(&canonical) != self.session.language
                            || !state.lsp_host.owns(&self.session, &canonical)
                        {
                            self.status = STALE;
                            return false;
                        }
                        state.register_file(canonical, &bytes, snapshot);
                    } else if let Some((id, _)) = state.definition_tab(path) {
                        state.select_tab(id);
                    } else {
                        self.status = STALE;
                        return false;
                    }
                    state.jump_to(origin, pos);
                    return true;
                }
                Err(oneshot::error::TryRecvError::Empty) => self.opening = Some(opening),
                _ => self.status = INVALID,
            }
        }
        false
    }
}
