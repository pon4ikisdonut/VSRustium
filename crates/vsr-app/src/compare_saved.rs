//! Read-only comparison. Keep the existing editor, selections, undo
//! history and conflict baseline intact, including on a failed refresh.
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

fn id() -> Id {
    Id::new("compare-with-saved")
}

pub(crate) fn eligible(state: &VsrAppState) -> Result<&EditorDocument, &'static str> {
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
    if !doc.is_dirty() {
        return Err("The active file has no unsaved changes.");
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
    phase: Phase,
}

enum Phase {
    Loading(oneshot::Receiver<anyhow::Result<Diff>>),
    Ready { diff: Diff, selected: usize, reset_scroll: bool },
    Error(String),
}

impl View {
    fn current(&self, state: &VsrAppState) -> bool {
        eligible(state).is_ok_and(|doc| {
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
            self.phase =
                Phase::Error("Editor or disk state changed. Refresh to compare again.".into());
            return;
        }
        let Phase::Loading(rx) = &mut self.phase else { return };
        self.phase = match rx.try_recv() {
            Ok(Ok(diff)) => Phase::Ready { diff, selected: 0, reset_scroll: true },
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
    let doc = match eligible(state) {
        Ok(doc) => doc,
        Err(reason) => {
            state.toast(NotificationLevel::Info, reason);
            return;
        }
    };
    let (Some(tab_id), Some(path)) = (state.active_tab, doc.path.clone()) else { return };
    let baseline = state.file_snapshots[&path];
    let buffer = doc.buffer.clone();
    let encoding = doc.encoding;
    let (mut tx, rx) = oneshot::channel();
    let view = View {
        path: path.clone(),
        document: doc.id,
        version: doc.version,
        encoding,
        baseline,
        conflict: state.conflict_state(&path).cloned(),
        phase: Phase::Loading(rx),
    };
    ctx.data_mut(|d| d.insert_temp(id(), Arc::new(Mutex::new(view))));
    crate::actions::open_overlay(state, Overlay::CompareSaved { tab_id });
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
            diff::load(&path, baseline, buffer, encoding)
        })
        .await
        .unwrap_or_else(|e| Err(e.into()));
        if tx.send(result).is_ok() {
            ctx.request_repaint();
        }
    });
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

fn grid(ui: &mut Ui, p: &ThemePalette, rows: diff::Rows<'_>, height: f32, reset: bool) {
    let width = ui.available_width();
    let font = FontId::monospace(13.);
    let row = ui.fonts(|f| f.row_height(&font)).max(16.) + 5.;
    ui.spacing_mut().item_spacing.y = 0.;
    let mut scroll = ScrollArea::both().id_salt("saved-lines");
    if reset {
        scroll = scroll.scroll_offset(egui::Vec2::ZERO);
    }
    scroll.auto_shrink([false, true]).max_height(height).min_scrolled_height(row).show_rows(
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

fn body(ui: &mut Ui, p: &ThemePalette, view: &mut View, height: f32) {
    let (diff, selected, reset) = match &mut view.phase {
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
    if diff.external || view.conflict.is_some() {
        ui.colored_label(p.warning_fg, "External change detected. Showing the disk snapshot. Saving still requires a conflict check.");
    }
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(
            p.git_deleted,
            format!("- Disk snapshot · {}", diff.disk.encoding.label()),
        );
        ui.colored_label(p.git_added, format!("+ Unsaved · {}", diff.buffer.encoding.label()));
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
    grid(ui, p, diff.rows(*selected), available, std::mem::take(reset));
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
    let height = (ctx.screen_rect().height() - 76.).clamp(90., 700.);
    let modal = egui::Modal::new(id()).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 60.).clamp(150., 1080.));
        ui.set_max_height(height + 52.);
        ui.horizontal_wrapped(|ui| {
            ui.heading("Compare with Saved");
            close |= ui.button("Close").clicked();
            refresh = ui
                .add_enabled(!matches!(view.phase, Phase::Loading(_)), egui::Button::new("Refresh"))
                .clicked();
        });
        let name = view.path.file_name().unwrap_or_default().to_string_lossy();
        ui.add(
            egui::Label::new(egui::RichText::new(review::text(&name).as_ref()).weak()).truncate(),
        )
        .on_hover_text(review::text(&view.path.to_string_lossy()).as_ref());
        ScrollArea::vertical()
            .id_salt("saved-body")
            .max_height(height - 24.)
            .auto_shrink([false, true])
            .show(ui, |ui| body(ui, &state.palette, &mut view, height - 24.));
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
        open(state, ctx);
    }
}
