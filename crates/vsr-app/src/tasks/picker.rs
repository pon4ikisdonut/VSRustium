//! The workbench owns the overlay, the overlay owns this request. Dropping
//! or replacing it discards late results, including approved launch requests.

use super::{Picker, Task, Workspace};
use crate::state::{Overlay, VsrAppState};
use egui::{Context, Id, Key, Modifiers, ScrollArea, Ui};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use vsr_core::NotificationLevel;

type Pending<T> = oneshot::Receiver<Result<T, String>>;
type Handle = Arc<Mutex<Dialog>>;

enum Stage {
    Loading(Pending<Picker>),
    Ready(Box<Picker>),
    Checking(Pending<Arc<Task>>),
}

struct Dialog {
    workspace: Arc<Workspace>,
    build_only: bool,
    stage: Stage,
}

fn background<T: Send + 'static>(
    state: &VsrAppState,
    work: impl FnOnce(&oneshot::Sender<Result<T, String>>) -> Result<T, String> + Send + 'static,
) -> Pending<T> {
    let (tx, rx) = oneshot::channel();
    let repaint = state.repaint_cb.clone();
    state.runtime.spawn_blocking(move || {
        let result = work(&tx);
        if tx.send(result).is_ok() {
            if let Some(repaint) = repaint {
                repaint();
            }
        }
    });
    rx
}

fn receive<T>(rx: &mut Pending<T>) -> Result<Option<T>, String> {
    match rx.try_recv() {
        Ok(result) => result.map(Some),
        Err(oneshot::error::TryRecvError::Empty) => Ok(None),
        Err(oneshot::error::TryRecvError::Closed) => Err("Task worker stopped".into()),
    }
}

impl Stage {
    fn poll(&mut self) -> Result<Option<Arc<Task>>, String> {
        match self {
            Self::Loading(rx) => {
                if let Some(picker) = receive(rx)? {
                    *self = Self::Ready(Box::new(picker));
                }
            }
            Self::Ready(_) => {}
            Self::Checking(rx) => return receive(rx),
        }
        Ok(None)
    }
}

fn id() -> Id {
    Id::new("workspace_task_picker")
}

pub(crate) fn is_open(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp::<Handle>(id()).is_some())
}

fn close(ctx: &Context) {
    ctx.data_mut(|data| data.remove::<Handle>(id()));
    ctx.memory_mut(|memory| memory.stop_text_input());
}

pub(crate) fn open(state: &mut VsrAppState, ctx: &Context, build_only: bool) {
    close(ctx);
    state.overlay = Overlay::None;
    let Some(snapshot) = Workspace::snapshot(state) else {
        state.toast(NotificationLevel::Error, "Open a folder to run tasks");
        return;
    };
    let workspace = Arc::new(snapshot);
    let request = workspace.clone();
    let stage = Stage::Loading(background(state, move |tx| {
        Picker::load(&request, build_only, || tx.is_closed())
    }));
    let dialog = Arc::new(Mutex::new(Dialog { workspace, stage, build_only }));
    ctx.data_mut(|data| data.insert_temp(id(), dialog));
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    let Some(handle) = ctx.data(|data| data.get_temp::<Handle>(id())) else { return };
    let mut dialog = handle.lock().unwrap_or_else(|e| e.into_inner());
    if !dialog.workspace.is_current(state) {
        close(ctx);
        return;
    }
    let task = match dialog.stage.poll() {
        Ok(task) => task,
        Err(error) => {
            close(ctx);
            state.toast(NotificationLevel::Error, error);
            return;
        }
    };
    let mut approved = None;
    let modal = egui::Modal::new(id()).show(ctx, |ui| {
        let Dialog { workspace, stage, build_only } = &mut *dialog;
        ui.set_width((ctx.screen_rect().width() - 70.).clamp(170., 600.));
        ui.heading(if *build_only { "Run Build Task" } else { "Run Task" });
        let Stage::Ready(picker) = stage else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if matches!(stage, Stage::Loading(_)) {
                    "Finding tasks…"
                } else {
                    "Checking task configuration…"
                });
            });
            return ui.button("Cancel").clicked();
        };
        picker.draw(ui, workspace);
        ui.horizontal(|ui| {
            let ready = picker.approved();
            if ui.add_enabled(ready.is_some(), egui::Button::new("Run")).clicked() {
                approved = ready;
            }
            ui.button("Cancel").clicked()
        })
        .inner
    });
    if modal.inner || modal.should_close() {
        close(ctx);
    } else if let Some(task) = task {
        close(ctx);
        task.run(state);
    } else if let Some((source, task)) = approved {
        dialog.stage = Stage::Checking(background(state, move |_| {
            task.validate(&source)?;
            Ok(task)
        }));
    }
}

impl Picker {
    fn draw(&mut self, ui: &mut Ui, workspace: &Workspace) {
        let height = (ui.ctx().screen_rect().height() - 220.).clamp(92., 540.);
        if !self.warnings.is_empty() {
            let warning = format!("{} task configuration issue(s)", self.warnings.len());
            ui.colored_label(ui.visuals().warn_fg_color, warning)
                .on_hover_text(self.warnings.join("\n"));
        }
        let edit = ui.add(
            egui::TextEdit::singleline(&mut self.filter)
                .desired_width(f32::INFINITY)
                .hint_text("Filter by task or folder"),
        );
        if self.focus_filter {
            edit.request_focus();
            self.focus_filter = false;
        }
        if edit.changed() {
            self.filter_tasks(workspace);
        }
        if self.visible.is_empty() {
            ui.label("No matching tasks");
            return;
        }
        let down = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown));
        let up = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp));
        let row_height = ui.spacing().interact_size.y;
        let list_height = height * 0.44;
        let mut scroll = ScrollArea::vertical()
            .id_salt("tasks")
            .min_scrolled_height(row_height)
            .max_height(list_height)
            .auto_shrink([false, true]);
        if self.reveal || down || up {
            let mut row = self.visible.iter().position(|&i| i == self.selected).unwrap_or(0);
            if down {
                row = (row + 1) % self.visible.len();
            } else if up {
                row = row.checked_sub(1).unwrap_or(self.visible.len() - 1);
            }
            self.select(workspace, self.visible[row]);
            let stride = row_height + ui.spacing().item_spacing.y;
            scroll = scroll
                .vertical_scroll_offset(((row as f32 + 0.5) * stride - list_height / 2.).max(0.));
            self.reveal = false;
        }
        scroll.show_rows(ui, row_height, self.visible.len(), |ui, rows| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            for row in rows {
                let index = self.visible[row];
                let entry = &self.tasks[index];
                let mut title = entry.title();
                if super::group(&entry.task)["isDefault"] == true {
                    title.push_str(" · default");
                }
                let item = egui::SelectableLabel::new(self.selected == index, title);
                let response = ui
                    .add_sized([ui.available_width(), row_height], item)
                    .on_hover_text(entry.source.path.display().to_string());
                if response.clicked() {
                    self.select(workspace, index);
                }
            }
        });
        ui.separator();
        let entry = &self.tasks[self.selected];
        ScrollArea::vertical()
            .id_salt(("preview", self.selected))
            .min_scrolled_height(row_height)
            .max_height(height - list_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.weak(entry.source.path.display().to_string());
                match &self.preview {
                    Ok(task) => {
                        ui.monospace(format!("{:?} {:?}", task.executable, task.args));
                        ui.label(format!("Working directory  {:?}", task.cwd));
                        for (key, value) in &task.env {
                            ui.monospace(format!("{key:?} = {value:?}"));
                        }
                    }
                    Err(error) => {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                }
            });
        ui.separator();
        ui.add_enabled(
            self.preview.is_ok(),
            egui::Checkbox::new(
                &mut self.trusted,
                "I trust this task to run locally with my permissions",
            ),
        );
    }
}
