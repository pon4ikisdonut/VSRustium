//! Read-only comparison. Keep the existing editor, selections, undo
//! history and conflict baseline intact, including on a failed refresh.
mod branch;
pub(crate) use branch::timeline;
mod diff;
#[cfg(test)]
mod tests;

use crate::state::{ConflictState, Overlay, VsrAppState};
use crate::theme::ThemePalette;
use crate::ui::review;
use diff::Diff;
use egui::{Align2, Context, FontId, Id, Key, Modifiers, ScrollArea, Ui};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{oneshot, Semaphore};
use vsr_core::{DocumentId, NotificationLevel};
use vsr_editor::{EditorDocument, EncodingInfo};
use vsr_workspace::FileSnapshot;

type Handle = Arc<Mutex<View>>;
static WORKERS: Semaphore = Semaphore::const_new(2);

/// Two immutable Git blobs use the same bounded alignment and rendering as
/// an editor comparison, without constructing or focusing an editor.
pub(crate) struct Snapshots {
    diff: Diff,
    selected: usize,
    reset: bool,
}

impl Snapshots {
    pub(crate) const MAX_BYTES: usize = diff::MAX_BYTES;

    pub(crate) fn new(before: &[u8], after: &[u8]) -> anyhow::Result<Self> {
        Ok(Self { diff: Diff::snapshots(before, after)?, selected: 0, reset: true })
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, p: &ThemePalette, height: f32, sides: (&str, &str)) {
        comparison(ui, p, &self.diff, &mut self.selected, &mut self.reset, height, sides);
    }
}

fn id() -> Id {
    Id::new("compare-with-saved")
}

pub(crate) fn eligible(state: &VsrAppState) -> Result<&EditorDocument, &'static str> {
    let doc = local_file(state)?;
    if !doc.is_dirty() {
        return Err("The active file has no unsaved changes.");
    }
    Ok(doc)
}

fn local_file(state: &VsrAppState) -> Result<&EditorDocument, &'static str> {
    let doc = state.active_doc().ok_or("Open a local text file first.")?;
    let path = doc.path.as_ref().ok_or("Save this file once before comparing.")?;
    if state.remote.is_mounted() || !path.is_absolute() || !state.file_snapshots.contains_key(path)
    {
        return Err("Comparison needs a local file with a saved version.");
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return Err("Comparison needs a local drive path.");
    }
    if doc.malformed_utf8_count > 0 {
        return Err("Comparison requires a valid UTF-8 document.");
    }
    if doc.buffer.len_bytes() > diff::MAX_BYTES {
        return Err("Comparison supports up to 1 MiB per side.");
    }
    Ok(doc)
}

struct View {
    path: PathBuf,
    document: DocumentId,
    version: u64,
    encoding: EncodingInfo,
    baseline: FileSnapshot,
    conflict: Option<ConflictState>,
    branch: Option<branch::Scope>,
    phase: Phase,
}

enum Loaded {
    Choices(branch::Picker),
    Comparison(Diff),
}

enum Phase {
    Loading(oneshot::Receiver<anyhow::Result<Loaded>>),
    Choosing(branch::Picker),
    Ready { diff: Diff, selected: usize, reset_scroll: bool },
    Error(String),
}

impl View {
    fn timeline(&self) -> bool {
        self.branch.as_ref().is_some_and(|scope| scope.timeline)
    }

    fn current(&self, state: &VsrAppState) -> bool {
        let editor = match &self.branch {
            Some(scope) if scope.current(state, &self.path) => local_file(state),
            Some(_) => return false,
            None => eligible(state),
        };
        editor.is_ok_and(|doc| {
            doc.id == self.document
                && doc.version == self.version
                && doc.encoding == self.encoding
                && doc.path.as_ref() == Some(&self.path)
                && state.file_snapshots.get(&self.path) == Some(&self.baseline)
                && state.conflict_state(&self.path) == self.conflict.as_ref()
        })
    }

    fn poll(&mut self, state: &VsrAppState) {
        if matches!(self.phase, Phase::Error(_)) {
            return;
        }
        if !self.current(state) {
            self.phase = Phase::Error(if self.timeline() {
                "Editor or repository changed. Choose a commit again in Timeline.".into()
            } else if self.branch.is_some() {
                "Editor or repository changed. Choose a branch again.".into()
            } else {
                "Editor or disk state changed. Refresh to compare again.".into()
            });
            return;
        }
        let Phase::Loading(rx) = &mut self.phase else { return };
        self.phase = match rx.try_recv() {
            Ok(Ok(Loaded::Choices(picker))) => Phase::Choosing(picker),
            Ok(Ok(Loaded::Comparison(diff))) => {
                Phase::Ready { diff, selected: 0, reset_scroll: true }
            }
            Ok(Err(e)) if self.timeline() => {
                Phase::Error(format!("Cannot compare with this commit. {e:#}"))
            }
            Ok(Err(e)) if self.branch.is_some() => {
                Phase::Error(format!("Cannot compare with this branch. {e:#}"))
            }
            Ok(Err(e)) => Phase::Error(format!("Cannot compare the saved file. {e:#}")),
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(_) => Phase::Error("Comparison stopped. Refresh to try again.".into()),
        };
    }
}

pub(crate) fn dismiss(ctx: &Context) {
    ctx.data_mut(|d| d.remove::<Handle>(id()));
}

pub(crate) fn open(state: &mut VsrAppState, ctx: &Context) {
    start(state, ctx, Target::Saved);
}

pub(crate) fn open_branch(state: &mut VsrAppState, ctx: &Context) {
    start(state, ctx, Target::Branch);
}

pub(crate) fn open_commit(state: &mut VsrAppState, ctx: &Context, entry: &timeline::Entry) {
    start(state, ctx, Target::Commit(entry));
}

enum Target<'a> {
    Saved,
    Branch,
    Commit(&'a timeline::Entry),
}

fn start(state: &mut VsrAppState, ctx: &Context, target: Target<'_>) {
    let editor = if matches!(target, Target::Saved) { eligible(state) } else { local_file(state) };
    let doc = match editor {
        Ok(doc) => doc,
        Err(reason) => {
            state.toast(NotificationLevel::Info, reason);
            return;
        }
    };
    let (Some(tab_id), Some(path)) = (state.active_tab, doc.path.clone()) else { return };
    let baseline = state.file_snapshots[&path];
    let encoding = doc.encoding;
    let (branch, phase) = match target {
        Target::Saved => (None, load_saved(state, ctx, path.clone(), baseline, doc)),
        Target::Branch => match branch::Scope::new(state, &path, false) {
            Ok(scope) => {
                let phase = scope.list(state, ctx);
                (Some(scope), phase)
            }
            Err(error) => {
                state.toast(NotificationLevel::Warning, error);
                return;
            }
        },
        Target::Commit(entry) => match entry.compare(state, ctx, doc, &path) {
            Ok((scope, phase)) => (Some(scope), phase),
            Err(error) => {
                state.toast(NotificationLevel::Warning, error);
                return;
            }
        },
    };
    let view = View {
        path: path.clone(),
        document: doc.id,
        version: doc.version,
        encoding,
        baseline,
        conflict: state.conflict_state(&path).cloned(),
        phase,
        branch,
    };
    ctx.data_mut(|d| d.insert_temp(id(), Arc::new(Mutex::new(view))));
    crate::actions::open_overlay(state, Overlay::CompareSaved { tab_id });
}

fn load_saved(
    state: &VsrAppState,
    ctx: &Context,
    path: PathBuf,
    baseline: FileSnapshot,
    doc: &EditorDocument,
) -> Phase {
    let buffer = doc.buffer.clone();
    let encoding = doc.encoding;
    let (mut tx, rx) = oneshot::channel();
    let ctx = ctx.clone();
    state.runtime.spawn(async move {
        // Closing or refreshing drops the receiver. Bound concurrent reads
        // even if a filesystem is slow and one read cannot be interrupted.
        let permit = tokio::select! {
            biased;
            _ = tx.closed() => return,
            permit = WORKERS.acquire() => permit,
        };
        let Ok(permit) = permit else { return };
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            diff::load(&path, baseline, buffer, encoding).map(Loaded::Comparison)
        })
        .await
        .unwrap_or_else(|e| Err(e.into()));
        if tx.send(result).is_ok() {
            ctx.request_repaint();
        }
    });
    Phase::Loading(rx)
}

fn display_line(line: &str) -> (String, &'static str) {
    let (body, ending) = [
        ("\r\n", "CRLF"),
        ("\n", "LF"),
        ("\r", "CR"),
        ("\x0b", "VT"),
        ("\x0c", "FF"),
        ("\u{85}", "NEL"),
        ("\u{2028}", "LS"),
        ("\u{2029}", "PS"),
    ]
    .into_iter()
    .find_map(|(suffix, label)| line.strip_suffix(suffix).map(|s| (s, label)))
    .unwrap_or((line, "EOF"));
    let trimmed = body.trim_end_matches(' ');
    let mut text = review::code(trimmed).replace('\t', "→   ");
    text.push_str(&"·".repeat(body.len() - trimmed.len()));
    (text, ending)
}

fn grid(ui: &mut Ui, p: &ThemePalette, diff: &diff::Diff, index: usize, height: f32, reset: bool) {
    let rows = diff.rows(index);
    let width = ui.available_width();
    let font = FontId::monospace(13.);
    let row = ui.fonts(|f| f.row_height(&font)).max(16.) + 5.;
    ui.spacing_mut().item_spacing.y = 0.;
    let mut scroll = ScrollArea::both().id_salt("saved-lines");
    if reset {
        scroll = scroll.scroll_offset(egui::Vec2::ZERO);
    }
    // A centered modal must keep its controls under the pointer when F7
    // switches between changes of different lengths.
    let height = height.min(row * diff.max_rows as f32);
    scroll.auto_shrink([false, false]).max_height(height).min_scrolled_height(row).show_rows(
        ui,
        row,
        rows.len(),
        |ui, visible| {
            for i in visible {
                let (old, new, line) = rows.row(i);
                let (sign, color) = match (old, new) {
                    (Some(_), None) => ("-", p.git_deleted),
                    (None, Some(_)) => ("+", p.git_added),
                    _ => (" ", p.editor_line_number_fg),
                };
                let (text, ending) = display_line(line);
                let galley = ui.painter().layout_no_wrap(text, font.clone(), p.editor_fg);
                let size = egui::vec2(width.max(184. + galley.size().x), row);
                let (area, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                let paint = ui.painter();
                paint.rect_filled(area, 0., p.editor_bg);
                if old.is_none() || new.is_none() {
                    paint.rect_filled(area, 0., color.gamma_multiply(0.14));
                }
                let number = |n: Option<usize>| n.map(|v| (v + 1).to_string()).unwrap_or_default();
                let labels = format!("{:>5} {:>5}  {sign}", number(old), number(new));
                let at = |x| egui::pos2(area.left() + x, area.center().y);
                paint.text(at(3.), Align2::LEFT_CENTER, labels, font.clone(), color);
                let x = 123.;
                paint.text(
                    at(x + galley.size().x + 12.),
                    Align2::LEFT_CENTER,
                    ending,
                    FontId::monospace(11.),
                    p.muted_fg,
                );
                paint.galley(at(x) - egui::vec2(0., galley.size().y * 0.5), galley, p.editor_fg);
            }
        },
    );
}

fn body(ui: &mut Ui, state: &VsrAppState, view: &mut View, height: f32) {
    let p = &state.palette;
    if let Some(scope) = &view.branch {
        scope.heading(ui);
    }
    let (diff, selected, reset) = match &mut view.phase {
        Phase::Choosing(picker) => {
            if let Some(choice) = picker.draw(ui, height) {
                if let Some(scope) = &mut view.branch {
                    view.phase = scope.compare(state, ui.ctx(), choice);
                }
            }
            return;
        }
        Phase::Loading(_) => {
            ui.spinner();
            return;
        }
        Phase::Error(error) => {
            ui.colored_label(p.error_fg, review::text(error).as_ref());
            return;
        }
        Phase::Ready { diff, selected, reset_scroll } => (diff, selected, reset_scroll),
    };
    if view.branch.is_some() && view.conflict.is_some() {
        ui.colored_label(
            p.warning_fg,
            "External change detected. The comparison uses the open editor.",
        );
    } else if diff.external || view.conflict.is_some() {
        ui.colored_label(p.warning_fg, "External change detected. Showing the disk snapshot. Saving still requires a conflict check.");
    }
    let left = if view.branch.is_some() { "Git snapshot" } else { "Disk snapshot" };
    let right = if view.branch.is_some() && state.active_doc().is_some_and(|doc| !doc.is_dirty()) {
        "Editor"
    } else {
        "Unsaved"
    };
    comparison(ui, p, diff, selected, reset, height, (left, right));
}

fn comparison(
    ui: &mut Ui,
    p: &ThemePalette,
    diff: &Diff,
    selected: &mut usize,
    reset: &mut bool,
    height: f32,
    (left, right): (&str, &str),
) {
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(p.git_deleted, format!("- {left} · {}", diff.disk.encoding.label()));
        ui.colored_label(p.git_added, format!("+ {right} · {}", diff.buffer.encoding.label()));
    });
    let count = diff.changes.len();
    if count == 0 {
        ui.label(if diff.disk.encoding == diff.buffer.encoding {
            "The two versions are identical."
        } else {
            "Only the UTF-8 byte order mark differs."
        });
        return;
    }
    if diff.approximate {
        ui.label("Large change shown as one block. It may include unchanged lines.");
    }
    let (mut prev, mut next) = ui.input_mut(|i| {
        (i.consume_key(Modifiers::SHIFT, Key::F7), i.consume_key(Modifiers::NONE, Key::F7))
    });
    ui.horizontal_wrapped(|ui| {
        prev |= ui
            .add_enabled(count > 1, egui::Button::new("Previous"))
            .on_hover_text("Shift+F7")
            .clicked();
        next |= ui.add_enabled(count > 1, egui::Button::new("Next")).on_hover_text("F7").clicked();
        if count > 1 && (prev || next) {
            *selected = (*selected + if next { 1 } else { count - 1 }) % count;
            *reset = true;
        }
        ui.strong(format!("Change {} of {count}", *selected + 1));
        ui.weak("Shift+F7 / F7");
    });
    let available = (height - ui.min_rect().height() - 8.).max(60.);
    grid(ui, p, diff, *selected, available, std::mem::take(reset));
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context, tab_id: u64) {
    let handle = ctx.data(|d| d.get_temp::<Handle>(id()));
    let Some(handle) = handle.filter(|_| state.active_tab == Some(tab_id)) else {
        dismiss(ctx);
        state.overlay = Overlay::None;
        return;
    };
    let mut view = handle.lock().unwrap_or_else(|e| e.into_inner());
    view.poll(state);
    let mut close = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let mut refresh = false;
    let from_branch = view.branch.is_some();
    let height = (ctx.screen_rect().height() - 76.).clamp(90., 700.);
    let modal = egui::Modal::new(id()).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 60.).clamp(150., 1080.));
        ui.set_max_height(height + 52.);
        ui.horizontal_wrapped(|ui| {
            ui.heading(if view.timeline() {
                "Compare with Commit"
            } else if from_branch {
                "Compare with Branch"
            } else {
                "Compare with Saved"
            });
            close |= ui.button("Close").clicked();
            if view.timeline() {
                return;
            }
            let label = if from_branch && !matches!(view.phase, Phase::Choosing(_)) {
                "Branches…"
            } else {
                "Refresh"
            };
            refresh = ui
                .add_enabled(!matches!(view.phase, Phase::Loading(_)), egui::Button::new(label))
                .clicked();
        });
        let name = view
            .branch
            .as_ref()
            .map(branch::Scope::label)
            .unwrap_or_else(|| view.path.file_name().unwrap_or_default().to_string_lossy());
        ui.add(
            egui::Label::new(egui::RichText::new(review::text(&name).as_ref()).weak()).truncate(),
        )
        .on_hover_text(review::text(&view.path.to_string_lossy()).as_ref());
        ScrollArea::vertical()
            .id_salt(("saved-body", matches!(view.phase, Phase::Choosing(_))))
            .max_height(height - 24.)
            .auto_shrink([false, true])
            .show(ui, |ui| body(ui, state, &mut view, height - 24.));
    });
    drop(view);
    if close || modal.should_close() {
        dismiss(ctx);
        state.overlay = Overlay::None;
        state.editor_focused = state.active_doc().is_some();
        state.terminal_focused = false;
        state.debug_console_focused = false;
        ctx.memory_mut(|m| m.stop_text_input());
    } else if refresh {
        start(state, ctx, if from_branch { Target::Branch } else { Target::Saved });
    }
}
