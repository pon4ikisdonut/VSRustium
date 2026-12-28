use super::{Input, VsrAppState};
use egui::Ui;

impl VsrAppState {
    pub(crate) fn debug_destination(&mut self, ui: &mut Ui) {
        if !cfg!(target_os = "linux") {
            return;
        }
        let mut selected = self.debug.container.selected;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut selected, false, "Local");
            ui.selectable_value(&mut selected, true, "Dev Container")
                .on_hover_text("Review a Python launch in the container chosen for new terminals.");
        });
        if selected != self.debug.container.selected {
            self.debug.launch.cancel_review();
            self.debug.container.cancel();
            self.debug.container.selected = selected;
            self.debug.status_message.clear();
        }
    }

    pub(crate) fn container_debug_review(&mut self, ui: &mut Ui) {
        egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 5)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 5.;
            if let Some(job) = &self.debug.container.pending {
                ui.spinner();
                ui.label(if job.approved { "Rechecking the approved container…" } else { "Checking the Docker bind mount…" });
                if ui.button("Cancel").clicked() {
                    self.debug.container.cancel();
                    self.debug.status_message.clear();
                }
                return;
            }
            let Some(plan) = &self.debug.container.review else {
                if !self.debug.status_message.is_empty() {
                    ui.label(&self.debug.status_message);
                }
                if let Some(error) = &self.debug.launch.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                match Input::capture(self) {
                    Ok(input) => {
                        ui.label(format!("Dev Container · {}", &input.route.id[..12]));
                        ui.weak("F5 checks the mounted folder. The adapter starts only after confirmation.");
                    }
                    Err(reason) if reason != self.debug.status_message => { ui.weak(reason); }
                    Err(_) => {}
                }
                return;
            };
            ui.strong("Review Dev Container launch");
            let route = &plan.input.route;
            let local = &plan.local;
            ui.label(format!("{:?}", local.config.name));
            ui.label("Configuration files");
            ui.monospace(format!("{:?}", route.root.join(".vscode/launch.json")));
            ui.monospace(format!("{:?}", route.config_path));
            ui.label("Container ID and start time");
            ui.monospace(&route.id);
            ui.monospace(&plan.instance.started);
            ui.label("Mount");
            ui.monospace(format!("{:?} → {:?}", route.root, local.mount.folder));
            ui.label("Docker command and arguments");
            let Ok(command) = plan.command() else {
                ui.colored_label(ui.visuals().error_fg_color, "Invalid Docker target. Cancel and review again.");
                if ui.button("Cancel").clicked() { self.debug.container.cancel(); }
                return;
            };
            let cmd = command.as_std();
            let args: Vec<_> = std::iter::once(cmd.get_program()).chain(cmd.get_args()).collect();
            ui.monospace(format!("{args:?}"));
            ui.label("Program");
            ui.monospace(format!("{:?} → {:?}", local.config.program, local.program));
            ui.label("Working directory");
            if let Some(cwd) = &local.config.cwd {
                ui.monospace(format!("{cwd:?} → {:?}", local.cwd));
            }
            ui.label("Program arguments");
            ui.monospace(format!("{:?}", local.config.args));
            if !local.config.env.is_empty() {
                ui.collapsing(format!("Environment ({})", local.config.env.len()), |ui| {
                    for (key, value) in &local.config.env {
                        ui.monospace(format!("{key:?} = {value:?}"));
                    }
                });
            }
            if local.config.stop_on_entry { ui.label("Stop on entry"); }
            ui.label("This runs Python code and debugger expressions in the selected container. It can change mounted files. No host fallback or published port.");
            let (start, cancel) = ui.horizontal_wrapped(|ui| (
                ui.button("Trust and Start in Container").clicked(),
                ui.button("Cancel").clicked()
            )).inner;
            if cancel {
                self.debug.container.cancel();
            } else if start {
                self.approve_container_debug();
            }
        });
    }
}
