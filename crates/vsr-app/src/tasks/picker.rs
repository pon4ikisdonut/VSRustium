//! The workbench owns the overlay, the overlay owns this request. Dropping
//! or replacing it discards late results, including approved launch requests.

use super::{plan::MAX_PARALLEL, runner, Destination, Group, Picker, Plan, Workspace};
use crate::state::{Overlay, VsrAppState};
use egui::{Context, Id, Key, Modifiers, ScrollArea, Ui};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use vsr_core::NotificationLevel;

pub(super) type Pending<T> = oneshot::Receiver<Result<T, String>>;
type Handle = Arc<Mutex<Dialog>>;

enum Stage {
    Loading(Pending<Picker>),
    Ready(Box<Picker>),
    Checking(Pending<Arc<Plan>>),
}

struct Dialog {
    workspace: Arc<Workspace>,
    scope: Group,
    session: std::sync::Weak<()>,
    stage: Stage,
}

pub(super) fn background<T: Send + 'static>(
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

pub(super) fn request<T: Send + 'static>(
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
pub(super) async fn checked(plan: Arc<Plan>, step: usize) -> Result<Arc<Plan>, String> {
    let task = plan.steps.get(step).ok_or("Invalid task step")?;
    let validate = || {
        let plan = plan.clone();
        tokio::task::spawn_blocking(move || plan.check_step(step))
    };
    if let Some(folder) = &task.container {
        validate().await.map_err(|e| e.to_string())??;
        if folder.route.task_folder().await? != **folder {
            return Err("Container folder changed. Review the task again.".into());
        }
    }
    validate().await.map_err(|e| e.to_string())??;
    Ok(plan)
}

pub(super) fn receive<T>(rx: &mut Pending<T>) -> Result<Option<T>, String> {
    match rx.try_recv() {
        Ok(result) => result.map(Some),
        Err(oneshot::error::TryRecvError::Empty) => Ok(None),
        Err(oneshot::error::TryRecvError::Closed) => Err("Task worker stopped".into()),
    }
}

impl Stage {
    fn poll(&mut self) -> Result<Option<Arc<Plan>>, String> {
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

pub(crate) fn open(state: &mut VsrAppState, ctx: &Context, scope: Group) {
    begin(state, ctx, scope, None);
}

pub(crate) fn rerun(state: &mut VsrAppState, ctx: &Context) {
    let Some(previous) = state.task_runner.last.clone() else {
        state.toast(NotificationLevel::Info, "No previous task in this window.");
        return;
    };
    begin(state, ctx, Group::All, Some(previous));
}

fn begin(state: &mut VsrAppState, ctx: &Context, scope: Group, previous: Option<runner::LastTask>) {
    close(ctx);
    state.overlay = Overlay::None;
    if scope == Group::Test && state.remote.is_mounted() {
        state.toast(NotificationLevel::Error, "Run Test Task requires a local workspace.");
        return;
    }
    if state.task_runner.busy() {
        state.toast(
            NotificationLevel::Info,
            "A task is running. Use Terminal → Terminate Task to stop it.",
        );
        return;
    }
    let Some(snapshot) = Workspace::snapshot(state) else {
        state.toast(NotificationLevel::Error, "Open a folder to run tasks");
        return;
    };
    let workspace = Arc::new(snapshot);
    let request = workspace.clone();
    let stage = Stage::Loading(background(state, move |tx| {
        let mut picker = Picker::load(&request, scope, || tx.is_closed())?;
        if let Some(previous) = previous {
            previous.select(&mut picker, &request)?;
        }
        Ok(picker)
    }));
    let session = state.git.session();
    let dialog = Arc::new(Mutex::new(Dialog { workspace, stage, scope, session }));
    ctx.data_mut(|data| data.insert_temp(id(), dialog));
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    let Some(handle) = ctx.data(|data| data.get_temp::<Handle>(id())) else { return };
    let mut dialog = handle.lock().unwrap_or_else(|e| e.into_inner());
    if !dialog.workspace.is_current(state)
        || !state.git.valid(&dialog.session)
        || (dialog.scope == Group::Test && state.remote.is_mounted())
        || state.should_quit
        || ctx.input(|i| i.viewport().close_requested())
    {
        close(ctx);
        if dialog.workspace.route != state.container_shell {
            state.toast(
                NotificationLevel::Error,
                "Container changed. Reopen Run Task to review the new target.",
            );
        }
        return;
    }
    let plan = match dialog.stage.poll() {
        Ok(plan) => plan,
        Err(error) => {
            close(ctx);
            state.toast(NotificationLevel::Error, error);
            return;
        }
    };
    let mut approved = None;
    let mut probe = false;
    let modal = egui::Modal::new(id()).show(ctx, |ui| {
        let Dialog { workspace, stage, scope, .. } = &mut *dialog;
        ui.set_width((ctx.screen_rect().width() - 70.).clamp(170., 600.));
        ui.heading(match scope {
            Group::All => "Run Task",
            Group::Build => "Run Build Task",
            Group::Test => "Run Test Task",
        });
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
        if let Ok(plan) = &picker.preview {
            if let Some(message) = plan.launch_blocker(state) {
                picker.trusted = false;
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
        }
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
    } else if let Some(plan) = plan {
        close(ctx);
        if let Err(error) = runner::start(state, dialog.workspace.clone(), plan) {
            state.toast(NotificationLevel::Error, error);
        }
    } else if let Some(plan) = approved {
        dialog.stage = Stage::Checking(request(state, checked(plan, 0)));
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
            if let Some(route) = workspace.route.as_ref().filter(|route| {
                self.scope != Group::Test || route.root == self.tasks[0].root(workspace).0
            }) {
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
        let down = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown));
        let up = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp));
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
            ui.label(if self.scope == Group::Test && self.filter.trim().is_empty() {
                "No test tasks for this target. Choose another target above."
            } else {
                "No matching tasks"
            });
            return false;
        }
        let row_height = ui.spacing().interact_size.y;
        let list_height = height * 0.44;
        let mut scroll = ScrollArea::vertical()
            .id_salt("tasks")
            .min_scrolled_height(row_height)
            .max_height(list_height)
            .auto_shrink([false, true]);
        if self.reveal || down || up {
            let mut row = self.visible.iter().position(|&i| Some(i) == self.selected).unwrap_or(0);
            if down && self.selected.is_some() {
                row = (row + 1) % self.visible.len();
            } else if up {
                row = row.checked_sub(1).unwrap_or(self.visible.len() - 1);
            }
            if down || up {
                self.select(workspace, self.visible[row]);
            }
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
                let item = egui::SelectableLabel::new(self.selected == Some(index), title);
                let response = ui
                    .add_sized([ui.available_width(), row_height], item)
                    .on_hover_text(entry.source.path.display().to_string());
                if response.clicked() {
                    self.select(workspace, index);
                }
            }
        });
        ui.separator();
        let Some(selected) = self.selected else {
            ui.weak("Choose a test task with ↑ or ↓, or click a row to review it.");
            return false;
        };
        let entry = &self.tasks[selected];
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
                    Ok(plan) => review(ui, plan),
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
                if self.preview.as_ref().is_ok_and(|plan| plan.background().is_some()) {
                    "I trust both commands to run together on this computer"
                } else if self.preview.as_ref().is_ok_and(|plan| plan.parallel != 0) {
                    "I trust these commands to run in parallel on this computer"
                } else if self.target.on_host() {
                    "I trust every step to run on the host with my permissions"
                } else {
                    "I trust every step and the configuration for this container"
                },
            ),
        );
        probe
    }
}

pub(super) fn review(ui: &mut Ui, plan: &Plan) {
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
    ui.weak(format!("Workspace folder  {}", plan.root.display()));
    let count = plan.steps.len();
    let nested = plan.nested();
    if plan.background().is_some() {
        ui.strong("Background prerequisite · 30 s to become ready");
        ui.weak("Step 2 starts in a terminal after step 1 signals readiness. Terminal → Terminate Task cancels both. The background service and its process group stop when the plan ends. Use a service that stays attached.");
    } else if plan.parallel != 0 {
        if plan.parallel == 1 {
            ui.strong(format!("{} · 1 shared prerequisite", plan.label));
        } else if nested {
            ui.strong(format!("{} · {count} steps · up to {MAX_PARALLEL} at once", plan.label));
            ui.weak("Steps start when their listed prerequisites succeed. Shared steps run once.");
        } else {
            ui.strong(format!("{} · {} commands in parallel", plan.label, plan.parallel));
        }
        ui.weak("Each command opens its own terminal. A failure or closing a terminal stops the other running steps. Changes already made cannot be undone.");
        if count > plan.parallel {
            ui.weak("The final command runs only after every prerequisite succeeds.");
        }
    } else if count > 1 || plan.steps[0].label != plan.source.title(&plan.label) {
        let summary =
            if count == 1 { "1 step".to_owned() } else { format!("{count} steps in order") };
        ui.strong(format!("{} · {summary}", plan.label));
        ui.weak(
            "Shared prerequisites run once. Failure or closing a step's terminal stops the plan.",
        );
    }
    if let Some(folder) = &plan.steps[0].container {
        ui.label(format!("Container  {}", folder.route.id));
        ui.label(format!("Container folder  {:?}", folder.path));
    }
    for (index, task) in plan.steps.iter().enumerate() {
        ui.push_id(index, |ui| {
            ui.separator();
            if nested && index < plan.parallel {
                ui.strong(format!("{}/{count}  {}", index + 1, task.label));
                let deps = &plan.after[index];
                if deps.is_empty() {
                    ui.weak("Ready at start");
                } else if let [step] = deps.as_slice() {
                    ui.weak(format!("Wait for step  {}", step + 1));
                } else {
                    let numbers = deps.iter().map(|n| (n + 1).to_string()).collect::<Vec<_>>();
                    ui.weak(format!("Wait for steps  {}", numbers.join(", ")));
                }
            } else if task.background.is_some() {
                ui.strong(format!("1/2  {} · Background", crate::ui::review::text(&task.label)));
            } else if plan.background().is_some() {
                ui.strong(format!("2/2  {} · After ready", crate::ui::review::text(&task.label)));
            } else if plan.parallel == 0 {
                ui.strong(format!("{}/{count}  {}", index + 1, task.label));
            } else if index < plan.parallel {
                ui.strong(format!("Parallel {}/{}  {}", index + 1, plan.parallel, task.label));
            } else {
                ui.strong(format!("After all succeed  {}", task.label));
            }
            let command = format!("{:?} {:?}", task.executable, task.args);
            ui.add(egui::Label::new(egui::RichText::new(command).monospace()).wrap());
            ui.label(format!("Working directory  {:?}", task.cwd));
            if let Some(background) = &task.background {
                background.review(ui);
            }
            match &task.matcher {
                Ok(Some(matcher)) => {
                    ui.label(format!(
                        "Problems  {} · local files in this folder",
                        matcher.summary()
                    ));
                }
                Err(reason) => {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!("problemMatcher disabled. {reason}"),
                    );
                }
                Ok(None) => {}
            }
            for (key, value) in &task.env {
                ui.monospace(format!("{key:?} = {value:?}"));
            }
            if let Some(folder) = &task.container {
                if task.cwd.to_str() != Some(folder.path.as_str()) {
                    ui.weak("Custom directories require /bin/sh in this container.");
                }
                if !task.env.is_empty() {
                    ui.weak(
                        "Container environment values are passed as CLI arguments. Avoid secrets.",
                    );
                }
                ui.collapsing("Host CLI arguments", |ui| {
                    match task.terminal_options(Some(&folder.route)) {
                        Ok(opts) => {
                            ui.monospace(format!(
                                "{:?} {:?}",
                                opts.shell.as_deref().unwrap_or_default(),
                                opts.args
                            ));
                        }
                        Err(error) => {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                        }
                    }
                });
            }
        });
    }
}
