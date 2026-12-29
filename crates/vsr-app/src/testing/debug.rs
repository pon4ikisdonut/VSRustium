//! One-shot, local Debug Test launches share the debugger's DAP session.
mod cursor;
pub(crate) use cursor::debug_at_cursor;
#[cfg(test)]
mod tests;

use super::{Explorer, Provider, Status, Target, TestId};
use crate::dap_host::PythonCode;
use crate::state::{ActivityView, Overlay, VsrAppState};
use crate::tasks::variables::command_path;
use egui::{Button, Ui};
use std::path::{Path, PathBuf};
use vsr_core::NotificationLevel;
use vsr_lsp::DapLaunchConfig;

#[derive(PartialEq)]
pub(super) struct Review {
    root: PathBuf,
    provider: Provider,
    test: TestId,
    cursor: Option<cursor::Target>,
    python_input: String,
    generation: u64,
    adapter: String,
    config: DapLaunchConfig,
}

fn selection<'a>(model: &'a Explorer, state: &VsrAppState) -> Result<&'a TestId, &'static str> {
    let id = model.tree.selected_test().ok_or("Select one Python test.")?;
    check(model, state, id)?;
    Ok(id)
}

fn check(model: &Explorer, state: &VsrAppState, id: &TestId) -> Result<(), &'static str> {
    if model.in_container || model.route.is_some() {
        return Err("Debug Test is unavailable in Dev Containers.");
    }
    if !model.can_start() || state.active_root() != Some(&model.root) {
        return Err("Choose an interpreter and trust the active folder before debugging.");
    }
    if state.dap_host.has_session() || state.task_runner.prelaunch() {
        return Err("Stop the current debug session first.");
    }
    if !model.provider.uses_python()
        || id.target != Target::Python
        || model.tests.get(id).is_none_or(|case| case.status == Status::Missing)
    {
        return Err("Discover tests again and select one Python test.");
    }
    if id.name.trim().is_empty()
        || id.name.trim_start().starts_with('-')
        || id.name.len() > 8192
        || id.name.chars().any(char::is_control)
    {
        return Err("This test ID cannot be debugged.");
    }
    Ok(())
}

pub(super) fn executable(command: &str, cwd: &Path) -> Result<String, String> {
    if command.is_empty() || command.starts_with('-') || command.chars().any(char::is_control) {
        return Err("Choose an executable without command-line arguments.".into());
    }
    let input = Path::new(command);
    let local;
    let command = if input.is_relative() && input.components().count() > 1 {
        local = cwd.join(input);
        local.to_str().ok_or("Expected a UTF-8 executable path")?
    } else {
        command
    };
    let path = vsr_lsp::find_in_path(command)
        .ok_or_else(|| format!("Cannot find executable '{command}'. Check the path or PATH."))?;
    // Keep the venv entry point. Canonicalizing its symlink can select system Python.
    let path = std::path::absolute(path).map_err(|err| err.to_string())?;
    #[cfg(windows)]
    if path.extension().is_none_or(|ext| !ext.eq_ignore_ascii_case("exe")) {
        return Err("Choose a Windows .exe executable.".into());
    }
    Ok(command_path(&path)?.into_owned())
}

impl Review {
    pub(super) fn at_cursor(&self) -> bool {
        self.cursor.is_some()
    }

    fn resolve(model: &Explorer, state: &VsrAppState, at_cursor: bool) -> Result<Self, String> {
        let (test, cursor) = if at_cursor {
            let (id, target) = cursor::Target::capture(model, state)?;
            (id, Some(target))
        } else {
            (selection(model, state)?.clone(), None)
        };
        let root = model.root.canonicalize().map_err(|err| err.to_string())?;
        if !root.is_dir() {
            return Err("The test folder is unavailable.".into());
        }
        let cwd = PathBuf::from(command_path(&root)?.as_ref());
        let program = executable(model.python.trim(), &cwd)?;
        let adapter = executable(crate::launch::adapter("debugpy")?.command, &cwd)?;
        let provider = if model.provider == Provider::Pytest { "pytest" } else { "unittest" };
        let mut args = vec![provider.into(), "debug".into(), test.name.to_string()];
        if let Some(target) = &cursor {
            target.configure(&model.root, &mut args)?;
        }
        Ok(Self {
            root: model.root.clone(),
            provider: model.provider,
            cursor,
            python_input: model.python.clone(),
            generation: state.dap_host.generation(),
            adapter,
            config: DapLaunchConfig {
                name: format!("Debug {provider} · {}", test.name),
                program: program.into(),
                args,
                cwd: Some(cwd),
                stop_on_entry: false,
                env: vec![("PYTHONUTF8".into(), "1".into())],
            },
            test,
        })
    }

    fn current(&self, model: &Explorer, state: &VsrAppState) -> bool {
        self.root == model.root
            && self.python_input == model.python
            && self.provider == model.provider
            && self.generation == state.dap_host.generation()
            && match &self.cursor {
                Some(target) => target.current(model, state, &self.test),
                None => selection(model, state) == Ok(&self.test),
            }
    }
}

pub(super) fn discard_stale(model: &mut Explorer, state: &VsrAppState) {
    if model.debug_review.as_ref().is_some_and(|review| !review.current(model, state)) {
        model.debug_review = None;
    }
}

fn confirm(model: &mut Explorer, state: &mut VsrAppState) -> Result<(), String> {
    model.reset_if_changed(state);
    let review = model.debug_review.take().ok_or("Review the selected test first.")?;
    // Re-resolve PATH and the working folder only on user actions, never per frame.
    if !review.current(model, state) || review != Review::resolve(model, state, review.at_cursor())?
    {
        return Err("Debug target changed. Review the selected test again.".into());
    }
    let spec = crate::launch::adapter("debugpy")?;
    let python = PythonCode { adapter: review.adapter, code: include_str!("python.py") };
    state.debug.launch.cancel_review();
    state.launch_debug_target(spec, review.config, Some(python));
    state.active_view = ActivityView::Debug;
    state.sidebar_visible = true;
    if state.overlay == Overlay::Testing {
        state.overlay = Overlay::None;
    }
    Ok(())
}

pub(super) fn show(ui: &mut Ui, state: &mut VsrAppState, model: &mut Explorer) {
    discard_stale(model, state);
    if !model.provider.uses_python() {
        return;
    }
    let Some(review) = &model.debug_review else {
        let selected = selection(model, state);
        if ui
            .add_enabled(selected.is_ok(), Button::new("Debug Test"))
            .on_disabled_hover_text(selected.err().unwrap_or_default())
            .on_hover_text("Review the selected test before launching debugpy")
            .clicked()
        {
            match Review::resolve(model, state, false) {
                Ok(review) => model.debug_review = Some(review),
                Err(error) => state.toast(NotificationLevel::Error, error),
            }
        }
        return;
    };

    ui.strong(format!("Debug locally · {}", review.provider.label()));
    ui.add(egui::Label::new(review.test.name.as_ref()).wrap());
    if let Some(cursor) = &review.cursor {
        ui.add(
            egui::Label::new(format!(
                "At cursor: {} · line {}",
                cursor.source.path.display(),
                cursor.source.line
            ))
            .wrap(),
        );
    }
    if let Some(cwd) = &review.config.cwd {
        ui.add(egui::Label::new(format!("Folder: {}", cwd.display())).wrap());
    }
    ui.add(egui::Label::new(format!("Python: {}", review.config.program.display())).wrap());
    ui.add(egui::Label::new(format!("Adapter: {}", review.adapter)).wrap());
    ui.label("Discovery imports project code. Debugging runs this test from saved files.");
    ui.horizontal_wrapped(|ui| {
        if ui.button("Start Debugging").clicked() {
            if let Err(error) = confirm(model, state) {
                state.toast(NotificationLevel::Error, error);
            }
        }
        if ui.button("Cancel").clicked() {
            model.debug_review = None;
        }
    });
}
