//! A single reviewed transaction of disjoint output and execution-count
//! replacements. Keep editor selections and line markers on unchanged text.
use super::{member_range, output_edits::Edits, top_level_tokens, MAX_FILE};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use vsr_editor::EditorDocument;

#[derive(Clone, Copy)]
pub(super) enum Scope {
    Cell(usize),
    All,
}

pub(super) struct Plan {
    scope: Scope,
    cells: usize,
    outputs: usize,
    counts: usize,
    text: String,
    edits: Edits<&'static str>,
}

impl Plan {
    pub(super) fn confirm(&self, ui: &mut egui::Ui) -> bool {
        let button = match self.scope {
            Scope::Cell(index) => {
                ui.strong(format!("Clear output from cell {}?", index + 1));
                "Clear Cell Outputs"
            }
            Scope::All => {
                ui.strong("Clear all code cell outputs?");
                "Clear All Outputs"
            }
        };
        ui.label(format!("Code cells affected  {}", self.cells));
        ui.label(format!("Outputs to remove  {}", self.outputs));
        ui.label(format!("Execution counts to reset  {}", self.counts));
        ui.weak("No code runs. The kernel keeps its state.");
        ui.button(button).clicked()
    }

    pub(super) fn apply(&self, doc: &mut EditorDocument, index: usize) -> Result<()> {
        if let Scope::Cell(selected) = self.scope {
            ensure!(selected == index, "Cell changed");
        }
        self.edits.apply(&self.text, doc)
    }
}

pub(super) fn prepare(text: String, cells: &[Value], scope: Scope) -> Result<Option<Plan>> {
    ensure!(text.len() <= MAX_FILE, "Notebook too large");
    if let Scope::Cell(index) = scope {
        ensure!(cells.get(index).is_some_and(|c| c["cell_type"] == "code"), "Select a code cell");
    }
    member_range(&text, "nbformat")?.context("Missing nbformat")?;
    let _ = member_range(&text, "nbformat_minor")?;
    let span = member_range(&text, "cells")?.context("Missing cells")?;
    let array = &text[span.clone()];
    let mut edits = Edits::new(&text);
    let mut affected = 0;
    let mut outputs = 0;
    let mut counts = 0;
    let items = top_level_tokens(array).skip(1).step_by(2);
    let mut seen = 0;
    for (index, (cell, item)) in cells.iter().zip(items).enumerate() {
        seen += 1;
        if matches!(scope, Scope::Cell(selected) if selected != index) {
            continue;
        }
        let start = span.start + item.start;
        let object = &array[item];
        member_range(object, "cell_type")?.context("Missing cell type")?;
        if cell["cell_type"] != "code" {
            continue;
        }
        let _ = member_range(object, "source")?;
        let mut changes = Vec::new();
        if let Some(range) = member_range(object, "outputs")? {
            let entries = cell["outputs"].as_array().context("Invalid outputs")?;
            if !entries.is_empty() {
                outputs += entries.len();
                changes.push((range, "[]"));
            }
        }
        if let Some(range) = member_range(object, "execution_count")? {
            let count = &cell["execution_count"];
            if !count.is_null() {
                ensure!(count.is_u64(), "Invalid execution count");
                counts += 1;
                changes.push((range, "null"));
            }
        }
        if changes.is_empty() {
            continue;
        }
        affected += 1;
        edits.append(&text, start, changes);
    }
    ensure!(seen == cells.len(), "Missing cells");
    if affected == 0 {
        return Ok(None);
    }
    ensure!(edits.fits(), "Notebook too large");
    Ok(Some(Plan { scope, cells: affected, outputs, counts, text, edits }))
}
