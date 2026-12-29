//! One explicit approval for a fixed snapshot in a fresh local kernel.
//! Only the current request ever reaches the Python bridge.
use super::{
    interpreter::Interpreter, member_range, multiline, output_edits::Edits, top_level_tokens,
    Execution, Preview, VsrAppState, MAX_CELL, MAX_FILE,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    ops::Range,
    sync::{Arc, Weak},
};
use vsr_editor::EditorDocument;

const MAX_STEPS: usize = 32;

#[derive(Clone)]
pub(super) struct Workspace {
    key: egui::Id,
    session: Weak<()>,
}

pub(super) fn workspace(state: &VsrAppState) -> Workspace {
    let key = egui::Id::new((
        &state.workspace_root,
        &state.workspace_file,
        &state.folders,
        state.remote.is_mounted(),
    ));
    Workspace { key, session: state.git.session() }
}

#[derive(Clone, Copy)]
pub(super) enum Scope {
    All,
    Above(usize),
    From(usize),
}

impl Scope {
    fn title(self) -> &'static str {
        match self {
            Self::All => "Run All",
            Self::Above(_) => "Run Above",
            Self::From(_) => "Run Cell and Below",
        }
    }

    fn confirm(self) -> &'static str {
        match self {
            Self::All => "Trust and Run All Locally",
            Self::Above(_) => "Trust and Run Above Locally",
            Self::From(_) => "Trust and Run From Here Locally",
        }
    }

    // The boundary is a physical cell index, before skipping markdown,
    // empty code or other non-runnable cells.
    fn range(self, count: usize) -> Result<Range<usize>> {
        match self {
            Self::All => Ok(0..count),
            Self::Above(i) if i < count => Ok(0..i),
            Self::From(i) if i < count => Ok(i..count),
            _ => anyhow::bail!("Current cell changed. Review again."),
        }
    }
}

pub(super) fn buttons(ui: &mut egui::Ui, index: usize, count: usize, ready: bool) -> Option<Scope> {
    let mut choice = None;
    let compact = ui.max_rect().width() < 340.;
    for (scope, hint) in [
        (Scope::All, "Review all non-empty code cells."),
        (Scope::Above(index), "Review code before the current cell, excluding this cell."),
        (Scope::From(index), "Review code from this cell to the end, including this cell."),
    ] {
        let enabled = ready && index < count && !matches!(scope, Scope::Above(0));
        let button = egui::Button::new(format!("{}…", scope.title()));
        if ui
            .add_enabled(enabled, if compact { button.small() } else { button })
            .on_hover_text(format!("{hint} Start a fresh local Python kernel only after approval."))
            .on_disabled_hover_text(if !ready {
                "Apply or revert the cell and shut down the current kernel first."
            } else {
                "There are no cells in this range."
            })
            .clicked()
        {
            choice = Some(scope);
        }
    }
    choice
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
    Revoked,
}

#[derive(Clone)]
pub(super) struct Batch {
    workspace: Workspace,
    scope: Scope,
    range: Range<usize>,
    original: Arc<str>,
    steps: Arc<[Step]>,
    phase: Phase,
    replies: Vec<Arc<Value>>,
    edits: Arc<Edits<String>>,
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
    pub(super) fn check_workspace(&mut self, workspace: &Workspace, exec: &mut Execution) {
        if self.phase != Phase::Revoked
            && (self.workspace.key != workspace.key
                || !self.workspace.session.ptr_eq(&workspace.session))
        {
            exec.cancel_prompt();
            if exec.kernel.is_some() {
                exec.shutdown();
            }
            exec.reply = None;
            self.phase = Phase::Revoked;
        }
    }

    pub(super) fn start(&mut self, exec: &mut Execution) {
        exec.cancel_prompt();
        self.phase = Phase::Running;
        exec.request_run(&self.steps[0].code);
    }

    pub(super) fn prepare(
        text: String,
        book: &Value,
        workspace: Workspace,
        scope: Scope,
    ) -> Result<Self> {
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
                "Batch execution supports Python notebooks only."
            );
        }
        let span = member_range(&text, "cells")?.context("Missing cells")?;
        let array = &text[span.clone()];
        let items = top_level_tokens(array).skip(1).step_by(2);
        let cells = book["cells"].as_array().context("Missing cells")?;
        let range = scope.range(cells.len())?;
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
            if !range.contains(&index) || cell["cell_type"] != "code" {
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
                "Select at most 32 non-empty code cells and 128 KiB of code."
            );
            steps.push(Step { index, span: span.start + item.start..span.start + item.end, code });
        }
        ensure!(seen == cells.len(), "Missing cells");
        ensure!(!steps.is_empty(), "No non-empty code cells in this range.");
        Ok(Self {
            workspace,
            scope,
            range,
            edits: Arc::new(Edits::new(&text)),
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
        let title = self.scope.title();
        match self.phase {
            Phase::Revoked => {
                ui.strong("Workspace changed. Approval and results were revoked.");
                return if ui.button("Back").clicked() { Intent::Discard } else { Intent::Wait };
            }
            Phase::Review => {
                let cwd = doc.path.as_deref().and_then(|p| p.parent());
                // Keep the approved boundary on screen while the user
                // scrolls through the code and interpreter details.
                let first = self.range.start + 1;
                let last = self.range.end;
                if first == last {
                    ui.strong(format!("{title} · Cell {first}"));
                } else {
                    ui.strong(format!("{title} · Cells {first}–{last} · {total} to run"));
                }
                return exec.prompt_batch(ui, cwd, self.scope.confirm(), |ui| {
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
                    "{title} · {}/{} · Cell {}",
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
                ui.strong(format!("{title} · {message}"));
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
            Intent::Cancel if self.phase == Phase::Revoked => return Ok(false),
            Intent::Shutdown if matches!(self.phase, Phase::Running | Phase::Stopping) => {
                exec.shutdown();
                exec.reply = None;
                self.phase = Phase::Finished("Kernel shut down.");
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
                ensure!(
                    matches!(self.phase, Phase::Finished(_)) && !self.replies.is_empty(),
                    "No completed results to apply."
                );
                self.edits.apply(&self.original, doc)?;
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
            self.phase = Phase::Finished("Stopped. Earlier side effects may remain.");
            return Ok(true);
        }
        if self.original.as_ref() != doc.buffer.text() {
            exec.shutdown();
            anyhow::bail!("Notebook changed. Execution stopped.");
        }
        let reply = exec.reply.take().unwrap();
        let step = &self.steps[self.replies.len()];
        if !Arc::make_mut(&mut self.edits).keep_reply(&self.original, step.span.clone(), &reply) {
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
            self.phase = Phase::Finished("Stopped at an error.");
        } else if let Some(next) = self.steps.get(self.replies.len()) {
            exec.request_run(&next.code);
        } else {
            self.phase = Phase::Finished("Completed.");
        }
        Ok(true)
    }
}
