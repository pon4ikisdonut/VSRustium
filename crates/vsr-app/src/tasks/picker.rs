//! The workbench owns the overlay, the overlay owns this request. Dropping
//! or replacing it discards late results, including approved launch requests.

use super::{Destination, Picker, Source, Task, Workspace};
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

fn request<T: Send + 'static>(
    state: &VsrAppState,
    job: impl std::future::Future<Output = Result<T, String>> + Send + 'static,
) -> Pending<T> {
    let (mut tx, rx) = oneshot::channel();
    let repaint = state.repaint_cb.clone();
    state.runtime.spawn(async move {
        tokio::select! {
            _ = tx.closed() => (),
            result = job => {
                if tx.send(result).is_ok() {
                    if let Some(repaint) = repaint { repaint(); }
                }
            }
        }
    });
    rx
}

/// Verify the task first so a changed source cannot trigger a container probe.
/// Recheck after the probe too, as the CLI may take several seconds.
pub(super) async fn checked(source: Arc<Source>, task: Arc<Task>) -> Result<Arc<Task>, String> {
    let validate = || {
        let task = task.clone();
        let source = source.clone();
        tokio::task::spawn_blocking(move || task.validate(&source))
    };
    if let Some(folder) = &task.container {
        validate().await.map_err(|e| e.to_string())??;
        if folder.route.task_folder().await? != **folder {
            return Err("Container folder changed. Review the task again.".into());
        }
    }
    validate().await.map_err(|e| e.to_string())??;
    Ok(task)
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
        if dialog.workspace.route != state.container_shell {
            state.toast(
                NotificationLevel::Error,
                "Container changed. Reopen Run Task to review the new target.",
            );
        }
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
    let mut probe = false;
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
        probe = picker.draw(ui, workspace);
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
        dialog.stage = Stage::Checking(request(state, checked(source, task)));
    } else if probe {
        let Dialog { workspace, stage, .. } = &mut *dialog;
        if let (Some(route), Stage::Ready(picker)) = (workspace.route.clone(), stage) {
            let rx = request(state, async move { route.task_folder().await });
            picker.set_target(workspace, Destination::Probing(rx));
        }
    }
}

impl Picker {
    fn destination(&mut self, ui: &mut Ui, workspace: &Workspace) {
        if let Destination::Probing(rx) = &mut self.target {
            match receive(rx) {
                Ok(Some(folder)) => {
                    self.set_target(workspace, Destination::Ready(Arc::new(folder)))
                }
                Err(error) => self.set_target(workspace, Destination::Failed(error)),
                Ok(None) => {}
            }
        }
        let mut local = self.target.on_host();
        ui.horizontal_wrapped(|ui| {
            ui.weak("Run on");
            ui.selectable_value(&mut local, true, "Host");
            if let Some(route) = &workspace.route {
                let name = workspace
                    .folders
                    .iter()
                    .find(|(path, _)| path == &route.root)
                    .map_or("Folder", |(_, name)| name.as_str());
                ui.selectable_value(
                    &mut local,
                    false,
                    format!("Dev Container {:.12} · {name}", route.id),
                )
                .on_hover_text(&route.id);
            } else {
                ui.weak("Choose Use for New Terminals in Dev Containers to connect.");
            }
        });
        if local != self.target.on_host() {
            self.set_target(workspace, if local { Destination::Host } else { Destination::Probe });
        }
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, workspace: &Workspace) -> bool {
        let height = (ui.ctx().screen_rect().height() - 250.).clamp(92., 540.);
        self.destination(ui, workspace);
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
            return false;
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
                if super::group(&entry.task, self.target.platform())["isDefault"] == true {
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
        let (root, name) = entry.root(workspace);
        let mut probe = false;
        ScrollArea::vertical()
            .id_salt(("preview", self.selected, self.target.on_host()))
            .min_scrolled_height(row_height)
            .max_height(height - list_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.strong(format!("Folder  {name}"));
                ui.weak(entry.source.path.display().to_string());
                if workspace.route.as_ref().is_some_and(|route| &route.root == root) {
                    match self.target {
                        Destination::Probe | Destination::Failed(_) => {
                            ui.weak("This runs /bin/pwd through the Dev Container CLI using the trusted configuration.");
                            probe = ui.button("Read container folder").clicked();
                        }
                        Destination::Probing(_) => { ui.spinner(); }
                        _ => {}
                    }
                }
                match &self.preview {
                    Ok(task) => {
                        ui.monospace(format!("{:?} {:?}", task.executable, task.args));
                        ui.label(format!("Working directory  {:?}", task.cwd));
                        if let Some(folder) = &task.container {
                            if task.cwd.to_str() != Some(folder.path.as_str()) {
                                ui.weak("Custom directories require /usr/bin/env with --chdir in this container.");
                            }
                            if !task.env.is_empty() {
                                ui.weak("Container environment values are passed as CLI arguments. Avoid secrets.");
                            }
                        }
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
                if self.target.on_host() {
                    "I trust this task to run on the host with my permissions"
                } else {
                    "I trust this task and configuration to run in this container"
                },
            ),
        );
        probe
    }
}
