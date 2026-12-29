//! Read-only inspection has no approval or apply path. A new receiver belongs
//! to each file selection. Leaving the view cancels any in-flight Git read.
mod source;
#[cfg(test)]
mod tests;

use super::git::{self, Inventory};
use crate::compare_saved::Snapshots;
use crate::state::{ActivityView, Overlay, VsrAppState};
use anyhow::{ensure, Context as _, Result};
use egui::{Context, Id, Key, Label, Modifiers, ScrollArea, Ui};
use source::Files;
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::oneshot;

type Handle = Arc<Mutex<View>>;

fn id() -> Id {
    Id::new("inspect-stash")
}

struct View {
    session: Weak<()>,
    observed_head: Option<String>,
    book: Arc<Inventory>,
    index: usize,
    files: Load<Files>,
    selected: Option<(usize, Load<Snapshots>)>,
}

enum Load<T> {
    Pending(oneshot::Receiver<Result<T>>),
    Ready(T),
    Error(String),
}

impl<T: Send + 'static> Load<T> {
    fn start<F: Future<Output = Result<T>> + Send + 'static>(
        state: &VsrAppState,
        ctx: &Context,
        book: Arc<Inventory>,
        read: impl FnOnce(Arc<Inventory>) -> F,
    ) -> Self {
        let task = read(book.clone());
        let lock = state.git.current.mutation.clone();
        let (mut tx, rx) = oneshot::channel();
        let ctx = ctx.clone();
        state.runtime.spawn(async move {
            let check = || async {
                ensure!(*book == Inventory::read(&book.root).await?,
                    "Repository or stash changed. Refresh Stashes and choose again.");
                book.check_identity()
            };
            let run = async {
                let _guard = lock.lock().await;
                check().await?;
                let value = task.await?;
                check().await?;
                Ok(value)
            };
            tokio::select! {
                biased;
                _ = tx.closed() => (),
                result = tokio::time::timeout(Duration::from_secs(30), run) => {
                    if tx.send(result.context("Stash inspection timed out.").and_then(|r| r)).is_ok() {
                        ctx.request_repaint();
                    }
                }
            }
        });
        Self::Pending(rx)
    }

    fn show(&mut self, ui: &mut Ui) -> Option<&mut T> {
        if let Self::Pending(rx) = self {
            *self = match rx.try_recv() {
                Ok(Ok(value)) => Self::Ready(value),
                Ok(Err(err)) => Self::Error(git::visible(&format!("{err:#}"), 512)),
                Err(oneshot::error::TryRecvError::Empty) => {
                    ui.spinner();
                    return None;
                }
                Err(_) => Self::Error("Stash inspection stopped.".into()),
            };
        }
        match self {
            Self::Ready(value) => Some(value),
            Self::Error(message) => {
                ui.colored_label(ui.visuals().error_fg_color, message.as_str());
                None
            }
            Self::Pending(_) => unreachable!(),
        }
    }
}

fn current(state: &VsrAppState, book: &Arc<Inventory>) -> bool {
    let repo = &state.git.current;
    state.sidebar_visible
        && state.active_view == ActivityView::SourceControl
        && repo.root.as_ref() == Some(&book.root)
        && !state.remote.contains_path(&book.root)
        && repo.stash.open
        && !repo.stash.compose
        && repo.stash.pending.is_none()
        && repo.stash.review.is_none()
        && repo.stash.book.as_ref().is_some_and(|active| Arc::ptr_eq(active, book))
}

pub(crate) fn open(state: &mut VsrAppState, ctx: &Context, index: usize) {
    let Some(book) = state.git.current.stash.book.clone() else { return };
    if !current(state, &book)
        || index >= book.entries.len()
        || crate::app::modal_input_active(state, ctx)
    {
        return;
    }
    let files = Load::start(state, ctx, book.clone(), move |book| async move {
        source::files(&book, index).await
    });
    let observed_head = state.git.current.snapshot.status.head_oid.clone();
    let view =
        View { session: state.git.session(), observed_head, book, index, files, selected: None };
    ctx.data_mut(|d| d.insert_temp(id(), Arc::new(Mutex::new(view))));
    crate::actions::open_overlay(state, Overlay::StashDiff);
}

pub(crate) fn dismiss(ctx: &Context) {
    ctx.data_mut(|d| d.remove::<Handle>(id()));
}

impl View {
    fn body(&mut self, state: &VsrAppState, ui: &mut Ui, height: f32) {
        let entry = &self.book.entries[self.index];
        ui.add(Label::new(format!("{} · {}", &entry.oid[..12], entry.subject)).truncate())
            .on_hover_text(&entry.oid);
        let Some(files) = self.files.show(ui) else { return };
        if let Some((index, load)) = &mut self.selected {
            let file = &files.rows[*index];
            ui.add(Label::new(format!("{} · {}", file.status(), file.name)).wrap());
            if let Some(snapshots) = load.show(ui) {
                let base = if file.version == "Untracked" {
                    "Empty".to_owned()
                } else {
                    format!("Base {}", &files.base[..12])
                };
                snapshots.show(ui, &state.palette, height, (&base, file.version));
            }
            return;
        }
        if files.rows.is_empty() {
            ui.label("No saved changes in this stash.");
            return;
        }
        ui.label(format!("{} saved versions · Base {}", files.rows.len(), &files.base[..12]));
        ui.weak("Choose a saved file to compare. Working files and the index stay unchanged.");
        ui.separator();
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        let row = ui.spacing().interact_size.y.max(24.);
        let available = (height - ui.min_rect().height() - 10.).max(2. * row);
        ScrollArea::vertical().id_salt(("stash-rows", &entry.oid)).max_height(available).show_rows(
            ui,
            row,
            files.rows.len(),
            |ui, range| {
                for index in range {
                    let file = &files.rows[index];
                    let label = format!("{} · {} · {}", file.version, file.status(), file.name);
                    if ui
                        .add_sized(
                            [ui.available_width(), row],
                            egui::SelectableLabel::new(false, label),
                        )
                        .clicked()
                    {
                        let file = file.clone();
                        let load = Load::start(
                            state,
                            ui.ctx(),
                            self.book.clone(),
                            move |book| async move { file.compare(&book).await },
                        );
                        self.selected = Some((index, load));
                    }
                }
            },
        );
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    let Some(handle) = ctx.data(|d| d.get_temp::<Handle>(id())) else {
        state.overlay = Overlay::None;
        return;
    };
    let mut view = handle.lock().unwrap_or_else(|e| e.into_inner());
    if !state.git.valid(&view.session)
        || !current(state, &view.book)
        || state.git.current.snapshot.status.head_oid != view.observed_head
    {
        dismiss(ctx);
        state.overlay = Overlay::None;
        return;
    }
    let mut close = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let height = (ctx.screen_rect().height() - 90.).clamp(90., 700.);
    let dialog = egui::Modal::new(id()).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 60.).clamp(150., 1080.));
        // The modal remembers the small spinner layout. Restore the available
        // height each pass so the outer scroll area can grow with the reply.
        ui.set_max_height(height + 52.);
        ui.horizontal_wrapped(|ui| {
            ui.heading(format!("View stash@{{{}}}", view.index));
            close |= ui.button("Close").clicked();
            if view.selected.is_some() && ui.button("Back to Files").clicked() {
                view.selected = None;
            }
        });
        ScrollArea::vertical()
            .id_salt(("stash-files", view.selected.is_some()))
            .max_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| view.body(state, ui, height));
    });
    if close || dialog.should_close() {
        dismiss(ctx);
        state.overlay = Overlay::None;
    }
}
