//! One explicit approval for a fixed snapshot in a fresh local kernel.
//! Only the current request ever reaches the Python bridge.
use super::{
    cells, interpreter::Interpreter, member_range, multiline, patch_cell, top_level_tokens,
    Execution, Preview, VsrAppState, MAX_CELL, MAX_FILE,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{ops::Range, sync::Arc};
use vsr_editor::{EditOp, EditorDocument};

const MAX_STEPS: usize = 32;

pub(super) fn workspace(state: &VsrAppState) -> egui::Id {
    egui::Id::new((
        &state.workspace_root,
        &state.workspace_file,
        &state.folders,
        state.remote.is_mounted(),
    ))
}

struct Step {
    index: usize,
    span: Range<usize>,
    code: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Review,
    Running,
    Stopping,
    Finished(&'static str),
}

#[derive(Clone)]
pub(super) struct Batch {
    workspace: egui::Id,
    original: Arc<str>,
    steps: Arc<[Step]>,
    phase: Phase,
    replies: Vec<Arc<Value>>,
    result_size: usize,
    selected: usize,
    preview: Preview,
}

pub(super) enum Intent {
    Wait,
    Pause,
    Start(Interpreter),
    Cancel,
    Shutdown,
    Apply,
    Discard,
}

impl Batch {
    // Notebook approval belongs only to this run and workspace. Never
    // inherit permission from language servers, tasks or an existing kernel.
    pub(super) fn check_workspace(&mut self, workspace: egui::Id, exec: &mut Execution) {
        if self.workspace != workspace {
            exec.cancel_prompt();
            if exec.kernel.is_some() {
                exec.shutdown();
            }
            exec.reply = None;
            self.workspace = workspace;
            self.phase =
                Phase::Finished("Workspace changed. Run All stopped and its approval was revoked.");
        }
    }

    pub(super) fn start(&mut self, exec: &mut Execution) {
        exec.cancel_prompt();
        self.phase = Phase::Running;
        exec.request_run(&self.steps[0].code);
    }

    pub(super) fn prepare(text: String, book: &Value, workspace: egui::Id) -> Result<Self> {
        ensure!(text.len() <= MAX_FILE, "Notebook exceeds 4 MiB.");
        member_range(&text, "nbformat")?.context("Missing nbformat")?;
        let _ = member_range(&text, "metadata")?;
        for language in [
            &book["metadata"]["language_info"]["name"],
            &book["metadata"]["kernelspec"]["language"],
        ] {
            ensure!(
                language.is_null()
                    || language.as_str().is_some_and(|s| s.eq_ignore_ascii_case("python")),
                "Run All supports Python notebooks only."
            );
        }
        let span = member_range(&text, "cells")?.context("Missing cells")?;
        let array = &text[span.clone()];
        let items = top_level_tokens(array).skip(1).step_by(2);
        let cells = book["cells"].as_array().context("Missing cells")?;
        ensure!(!cells.is_empty(), "No non-empty code cells to run.");
        let mut seen = 0;
        let mut steps = Vec::new();
        let mut total = 0;
        for (index, item) in items.enumerate() {
            let cell = cells.get(index).context("Cell list changed.")?;
            seen += 1;
            let object = &array[item.clone()];
            let kind = member_range(object, "cell_type")?.context("Missing cell type")?;
            ensure!(
                cell["cell_type"] == serde_json::from_str::<String>(&object[kind])?,
                "Cell type changed."
            );
            if cell["cell_type"] != "code" {
                continue;
            }
            // Read the exact bytes behind the review, even if a cached cell
            // was replaced without changing the document version.
            let source = member_range(object, "source")?.context("Missing code")?;
            let raw = serde_json::from_str::<Value>(&object[source])?;
            ensure!(raw == cell["source"], "Cell source changed.");
            let code = multiline(&raw, "").context("Invalid source")?;
            if code.trim().is_empty() {
                continue;
            }
            if member_range(object, "outputs")?.is_some() {
                ensure!(cell["outputs"].is_array(), "Invalid outputs");
            }
            if member_range(object, "execution_count")?.is_some() {
                let count = &cell["execution_count"];
                ensure!(count.is_null() || count.is_u64(), "Invalid execution count");
            }
            total += code.len();
            ensure!(
                steps.len() < MAX_STEPS && total <= MAX_CELL,
                "Run All supports up to 32 non-empty code cells and 128 KiB of code."
            );
            steps.push(Step { index, span: span.start + item.start..span.start + item.end, code });
        }
        ensure!(seen == cells.len(), "Missing cells");
        ensure!(!steps.is_empty(), "No non-empty code cells to run.");
        Ok(Self {
            workspace,
            result_size: text.len(),
            original: text.into(),
            steps: steps.into(),
            phase: Phase::Review,
            replies: Vec::new(),
            selected: 0,
            preview: Preview::default(),
        })
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        exec: &mut Execution,
        doc: &EditorDocument,
    ) -> Intent {
        let total = self.steps.len();
        let done = self.replies.len();
        match self.phase {
            Phase::Review => {
                let cwd = doc.path.as_deref().and_then(|p| p.parent());
                return exec.prompt_all(ui, cwd, |ui| {
                    ui.strong(format!("Run All · {total} non-empty code cells"));
                    ui.label("Use a fresh local Python kernel. Run in order and stop on error. Review the results before replacing outputs.");
                    for step in self.steps.iter() {
                        ui.separator();
                        ui.strong(format!("Cell {}", step.index + 1));
                        super::interpreter::review_code(ui, &step.code);
                    }
                }).map_or(Intent::Wait, Intent::Start);
            }
            Phase::Running | Phase::Stopping => {
                ui.strong(format!(
                    "Run All · {}/{} · Cell {}",
                    done + 1,
                    total,
                    self.steps[done].index + 1
                ));
                if self.phase == Phase::Running {
                    if ui.button("Interrupt").clicked() {
                        return Intent::Cancel;
                    }
                } else {
                    ui.label("Interrupting Python…");
                }
                if ui.button("Shut Down Kernel").clicked() {
                    return Intent::Shutdown;
                }
            }
            Phase::Finished(message) => {
                ui.strong(message);
                ui.label(format!(
                    "{done} of {total} results ready. Unrun cells keep their existing outputs."
                ));
                if done > 0 && ui.button("Apply Results").on_hover_text("Replace completed cells’ outputs and counts in one undoable edit. Does not save.").clicked() {
                    return Intent::Apply;
                }
                if ui.button(if done > 0 { "Discard Results" } else { "Back" }).clicked() {
                    return Intent::Discard;
                }
            }
        }
        egui::ScrollArea::vertical().id_salt("run-all-output").show(ui, |ui| {
            exec.show_status(ui);
            if let Some(reply) = self.replies.get(self.selected) {
                let index = self.steps[self.selected].index;
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("Cell {}", index + 1));
                    if self.selected > 0 && ui.button("Previous Result").clicked() {
                        self.selected -= 1;
                    }
                    if self.selected + 1 < done && ui.button("Next Result").clicked() {
                        self.selected += 1;
                    }
                });
                self.preview.show(ui, reply, index, Some(reply));
            }
        });
        // A reply can arrive between pointer down and the release that
        // actually clicks Interrupt or Shut Down Kernel.
        if self.phase == Phase::Running && ui.input(|i| i.pointer.primary_down()) {
            Intent::Pause
        } else {
            Intent::Wait
        }
    }

    /// Run after the modal's close/interrupt controls, even if a matching
    /// reply arrived on this frame. Never chain through a cancellation.
    pub(super) fn update(
        &mut self,
        intent: Intent,
        exec: &mut Execution,
        doc: &mut EditorDocument,
    ) -> Result<bool> {
        match intent {
            Intent::Pause => return Ok(true),
            Intent::Cancel if self.phase == Phase::Running => {
                self.phase = Phase::Stopping;
                exec.interrupt();
            }
            Intent::Cancel if self.phase == Phase::Review => {
                exec.cancel_prompt();
                return Ok(false);
            }
            Intent::Shutdown => {
                exec.shutdown();
                exec.reply = None;
                self.phase = Phase::Finished("Kernel shut down. Run All stopped.");
            }
            Intent::Start(python) if self.phase == Phase::Review => {
                ensure!(
                    exec.kernel.is_none()
                        && exec.reply.is_none()
                        && self.original.as_ref() == doc.buffer.text(),
                    "Notebook changed. Review again."
                );
                let cwd = doc.path.as_deref().and_then(|p| p.parent()).map(|p| p.to_owned());
                exec.kernel = Some(super::bridge::Kernel::start(python, cwd));
                self.start(exec);
            }
            Intent::Discard => return Ok(false),
            Intent::Apply => {
                self.apply(doc)?;
                return Ok(false);
            }
            _ => {}
        }
        if self.phase == Phase::Review {
            return Ok(exec.prompt_open());
        }
        if !matches!(self.phase, Phase::Running | Phase::Stopping) || exec.busy() {
            return Ok(true);
        }
        if self.phase == Phase::Stopping || exec.reply.is_none() || exec.kernel.is_none() {
            exec.reply = None;
            self.phase = Phase::Finished("Run All stopped. Earlier side effects may remain.");
            return Ok(true);
        }
        if self.original.as_ref() != doc.buffer.text() {
            exec.shutdown();
            anyhow::bail!("Notebook changed. Run All stopped.");
        }
        let reply = exec.reply.take().unwrap();
        let step = &self.steps[self.replies.len()];
        let updated = patch_cell(&self.original[step.span.clone()], &step.code, Some(&reply));
        if let Some(cell) =
            updated.filter(|new| self.result_size - step.span.len() + new.len() <= MAX_FILE)
        {
            self.result_size = self.result_size - step.span.len() + cell.len();
        } else {
            self.phase =
                Phase::Finished("Output exceeds 4 MiB. Stopped before keeping this result.");
            return Ok(true);
        }
        let success = reply["status"] == "ok"
            && reply["outputs"]
                .as_array()
                .is_some_and(|items| items.iter().all(|item| item["output_type"] != "error"));
        self.selected = self.replies.len();
        self.replies.push(reply);
        if !success {
            self.phase = Phase::Finished("Run All stopped at an error.");
        } else if let Some(next) = self.steps.get(self.replies.len()) {
            exec.request_run(&next.code);
        } else {
            self.phase = Phase::Finished("Run All completed.");
        }
        Ok(true)
    }

    fn apply(&self, doc: &mut EditorDocument) -> Result<()> {
        let original = doc.buffer.text();
        ensure!(self.original.as_ref() == original, "Notebook changed. Cannot apply results.");
        let mut text = String::with_capacity(self.result_size);
        let mut offset = 0;
        for (step, reply) in self.steps.iter().zip(&self.replies) {
            text.push_str(&original[offset..step.span.start]);
            let cell = patch_cell(&original[step.span.clone()], &step.code, Some(reply))
                .context("Cannot apply cell")?;
            text.push_str(&cell);
            offset = step.span.end;
        }
        text.push_str(&original[offset..]);
        ensure!(text.len() == self.result_size && text.len() <= MAX_FILE, "Invalid result size");
        if text != original {
            cells::commit(doc, EditOp::new(0, original, text));
        }
        Ok(())
    }
}
