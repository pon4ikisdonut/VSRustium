//! A source navigator, independent of the trusted unittest/pytest collector.
//! A definition can generate zero, one or many runtime cases.
mod definitions;
#[cfg(test)]
mod tests;

use super::{Provider, Scan, DEBOUNCE};
use crate::state::{Overlay, TabContent, VsrAppState};
use crate::testing::Source;
use egui::{Context, Ui};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::oneshot;
use vsr_core::LanguageId;
use vsr_workspace::FileSnapshot;

const FILE_LIMIT: usize = 50_000;
const FILE_BYTES: u64 = 1024 * 1024;
const TOTAL_BYTES: u64 = 16 * FILE_BYTES;
const MAX_ROWS: usize = 25_000;
const EXCLUDED: &[&str] =
    &[".venv", "venv", "__pycache__", "vendor", ".tox", ".nox", ".pytest_cache"];

pub(super) fn relevant(provider: Provider, path: &Path) -> bool {
    !excluded(path)
        && (super::relevant(provider, path)
            || matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some(".gitignore" | ".ignore" | ".git" | "tests" | "test")
            ))
}

fn excluded(path: &Path) -> bool {
    path.iter().any(|part| part.to_str().is_some_and(|s| EXCLUDED.contains(&s)))
}

fn candidate(path: &Path, provider: Provider) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    if excluded(path) || !name.ends_with(".py") {
        return false;
    }
    match provider {
        Provider::Pytest => name.starts_with("test_") || name.ends_with("_test.py"),
        Provider::Python => name.starts_with("test"),
        _ => false,
    }
}

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

fn local(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else { return false };
    if !path.canonicalize().is_ok_and(|p| p == path) {
        return false;
    }
    // A submodule normally has a .git file, a nested repository a .git
    // directory. Do not follow either or descend through reparse points.
    let mut folder = root.to_owned();
    for component in relative.parent().into_iter().flat_map(Path::iter) {
        folder.push(component);
        if !folder.symlink_metadata().is_ok_and(|m| crate::file_access::regular(&m, true))
            || !matches!(folder.join(".git").symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            return false;
        }
    }
    true
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let file = crate::file_access::open_regular(path)?;
    let size = file.metadata()?.len();
    if size > FILE_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != size {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

struct Row {
    label: String,
    source: Source,
    snapshot: FileSnapshot,
}

impl Row {
    fn current(&self, state: &VsrAppState) -> bool {
        let path = &self.source.path;
        state.active_root().is_some_and(|root| local(root, path))
            && !state.tabs.iter().any(|tab| matches!(&tab.content, TabContent::Editor(doc)
                if doc.path.as_ref() == Some(path) && (doc.is_dirty() ||
                    state.file_snapshots.get(path).is_none_or(|old| old.fnv1a_hash != self.snapshot.fnv1a_hash))))
            && read(path).is_ok_and(|bytes| FileSnapshot::from_bytes(&bytes, 0) == self.snapshot)
    }
}

#[derive(Default)]
struct Index {
    rows: Vec<Row>,
    skipped: usize,
}

fn scan(root: &Path, provider: Provider, cancel: &Arc<AtomicBool>) -> io::Result<Index> {
    check_cancel(cancel)?;
    if root.canonicalize()? != root || !root.is_dir() {
        return Err(io::Error::other("Workspace folder changed. Reopen it."));
    }
    let exclude: Vec<_> = EXCLUDED.iter().map(|name| format!("**/{name}")).collect();
    let paths = vsr_workspace::index_workspace_files(root, &exclude, FILE_LIMIT + 1, Some(cancel))
        .map_err(io::Error::other)?;
    check_cancel(cancel)?;
    if paths.len() > FILE_LIMIT {
        return Err(io::Error::other("Over 50,000 files. Open a smaller folder."));
    }
    let mut parser = tree_sitter::Parser::new();
    let (grammar, _) = vsr_syntax::grammar_spec(LanguageId::Python)
        .ok_or_else(|| io::Error::other("Missing Python grammar."))?;
    parser.set_language(&grammar).map_err(io::Error::other)?;
    let mut budget = TOTAL_BYTES;
    let mut remaining = 4 * 1024 * 1024usize;
    let mut index = Index::default();
    for path in paths {
        check_cancel(cancel)?;
        let Ok(relative) = path.strip_prefix(root) else { continue };
        if !candidate(relative, provider) || !local(root, &path) {
            continue;
        }
        let Some(file) = relative.to_str().filter(|s| !s.contains(char::is_control)) else {
            index.skipped += 1;
            continue;
        };
        let Ok(bytes) = read(&path) else {
            index.skipped += 1;
            continue;
        };
        budget = budget
            .checked_sub(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("Python test sources exceed 16 MiB."))?;
        if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
            index.skipped += 1;
            continue;
        }
        let snapshot = FileSnapshot::from_bytes(&bytes, 0);
        let parsed =
            definitions::collect(&mut parser, provider, &bytes, cancel, |class, name, line| {
                let size = path.as_os_str().len() + file.len() + class.len() + name.len() + 32;
                remaining = remaining
                    .checked_sub(size)
                    .filter(|_| index.rows.len() < MAX_ROWS)
                    .ok_or_else(|| {
                        io::Error::other("Too many Python definitions. Open a smaller folder.")
                    })?;
                let dot = if class.is_empty() { "" } else { "." };
                index.rows.push(Row {
                    label: format!("{class}{dot}{name} · {file}:{line}"),
                    source: Source { path: path.clone(), line },
                    snapshot,
                });
                Ok(())
            })?;
        if !parsed {
            index.skipped += 1;
        }
    }
    check_cancel(cancel)?;
    Ok(index)
}

pub(super) struct Preview {
    due: Option<Instant>,
    scan: Option<Scan<Index>>,
    index: Option<Index>,
    notice: Option<String>,
}

impl Default for Preview {
    fn default() -> Self {
        Self { due: Some(Instant::now()), scan: None, index: None, notice: None }
    }
}

impl Preview {
    pub(super) fn pause(&mut self) {
        if self.scan.take().is_some() {
            self.due = Some(Instant::now());
        }
    }

    pub(super) fn changed(&mut self, now: Instant) {
        self.scan = None;
        self.index = None;
        self.due = Some(now + DEBOUNCE);
        self.notice = None;
    }

    fn tick(
        &mut self,
        state: &VsrAppState,
        ctx: &Context,
        provider: Provider,
        enabled: bool,
        now: Instant,
    ) {
        if let Some(task) = &mut self.scan {
            let result = match task.result.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => return,
                Err(_) => Err(io::Error::other("Worker stopped.")),
                Ok(result) => result,
            };
            self.scan = None;
            match result {
                Ok(index) => self.index = Some(index),
                Err(err) => self.notice = Some(format!("Python preview failed. {err}")),
            }
            return;
        }
        if !enabled {
            return;
        }
        let Some(due) = self.due else { return };
        if due > now {
            ctx.request_repaint_after(due - now);
            return;
        }
        let Some(root) = state.active_root().cloned() else { return };
        self.due = None;
        self.notice = None;
        self.index = None;
        let (tx, result) = oneshot::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.scan = Some(Scan { cancel: cancel.clone(), result });
        let ctx = ctx.clone();
        state.runtime.spawn_blocking(move || {
            if tx.send(scan(&root, provider, &cancel)).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn show(
        &mut self,
        state: &mut VsrAppState,
        ui: &mut Ui,
        provider: Provider,
        enabled: &mut bool,
        empty: bool,
    ) {
        let mut refresh = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(enabled, "Auto Preview")
                .on_hover_text("Scan saved Python files for test definitions without running code.")
                .changed()
            {
                self.pause();
                self.due = Some(Instant::now());
            }
            if self.scan.is_some() {
                if ui.small_button("Cancel Preview").clicked() {
                    self.scan = None;
                    self.notice = Some("Preview cancelled.".into());
                }
            } else {
                refresh = ui
                    .small_button("Refresh")
                    .on_hover_text("Refresh Python source preview")
                    .clicked();
            }
        });
        let now = Instant::now();
        if refresh {
            self.due = Some(now);
        }
        self.tick(state, ui.ctx(), provider, *enabled || refresh, now);
        if let Some(message) = &self.notice {
            ui.colored_label(state.palette.warning_fg, message);
        }
        let Some(index) = &self.index else { return };
        let mut stale = false;
        egui::CollapsingHeader::new(format!("Python definitions · {}", index.rows.len()))
            .id_salt(("python-preview", empty))
            .default_open(empty)
            .show(ui, |ui| {
                ui.weak("Saved files only. Discover collects runnable tests.");
                if index.skipped > 0 {
                    ui.weak(format!("Unsupported files skipped · {}", index.skipped));
                }
                let height = ui.text_style_height(&egui::TextStyle::Body);
                egui::ScrollArea::vertical()
                    .id_salt("python-definitions")
                    .max_height(90.)
                    .show_rows(ui, height, index.rows.len(), |ui, range| {
                        for row in &index.rows[range] {
                            let text =
                                egui::RichText::new(&row.label).color(ui.visuals().hyperlink_color);
                            if ui
                                .add(
                                    egui::Label::new(text)
                                        .truncate()
                                        .selectable(false)
                                        .sense(egui::Sense::click()),
                                )
                                .on_hover_text(&row.label)
                                .clicked()
                            {
                                if row.current(state) {
                                    row.source.open(state);
                                    if state.overlay == Overlay::Testing {
                                        state.overlay = Overlay::None;
                                    }
                                } else {
                                    stale = true;
                                }
                            }
                        }
                    });
            });
        if stale {
            self.index = None;
            self.notice = Some("Source changed. Save it and refresh the preview.".into());
        }
        ui.separator();
    }
}
