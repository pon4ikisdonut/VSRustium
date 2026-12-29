//! A single reviewed transaction of disjoint output and execution-count
//! replacements. Keep editor selections and line markers on unchanged text.
use super::{member_range, top_level_tokens, MAX_FILE};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::ops::Range;
use vsr_editor::{EditGroup, EditOp, EditorDocument};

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
    changes: Vec<Replacement>,
}

struct Replacement {
    bytes: Range<usize>,
    value: &'static str,
    // Original scalar offsets and the right edge after all preceding edits.
    chars: Range<usize>,
    new_end: usize,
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

    fn position(&self, original: usize) -> usize {
        let i = self.changes.partition_point(|change| change.chars.start < original);
        if i == 0 {
            return original;
        }
        let change = &self.changes[i - 1];
        if original >= change.chars.end {
            return change.new_end + (original - change.chars.end);
        }
        // As in the text editor, retain the relative position within the
        // replacement where possible, clamping to its right edge.
        let new_len = change.value.len(); // Only "null" and "[]".
        change.new_end - new_len + (original - change.chars.start).min(new_len)
    }

    pub(super) fn apply(&self, doc: &mut EditorDocument, index: usize) -> Result<()> {
        ensure!(self.text == doc.buffer.text(), "Notebook changed");
        if let Scope::Cell(selected) = self.scope {
            ensure!(selected == index, "Cell changed");
        }
        let mut cursors = doc.cursors.clone();
        for cursor in &mut cursors {
            cursor.anchor = self.position(cursor.anchor);
            cursor.head = self.position(cursor.head);
        }
        let ops = self
            .changes
            .iter()
            .rev()
            .map(|change| {
                EditOp::new(change.chars.start, &self.text[change.bytes.clone()], change.value)
            })
            .collect();
        doc.apply_ops(ops, cursors, EditGroup::Command);
        Ok(())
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
    let mut replacements = Vec::new();
    let mut size = text.len();
    let mut from = 0;
    let mut old_chars = 0;
    let mut new_chars = 0;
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
        changes.sort_unstable_by_key(|(range, _)| range.start);
        for (range, replacement) in changes {
            // Count each scalar once, even in a large minified notebook.
            let bytes = start + range.start..start + range.end;
            let gap = text[from..bytes.start].chars().count();
            let original_start = old_chars + gap;
            old_chars = original_start + text[bytes.clone()].chars().count();
            new_chars += gap + replacement.len();
            size = size - bytes.len() + replacement.len();
            from = bytes.end;
            replacements.push(Replacement {
                bytes,
                value: replacement,
                chars: original_start..old_chars,
                new_end: new_chars,
            });
        }
    }
    ensure!(seen == cells.len(), "Missing cells");
    if affected == 0 {
        return Ok(None);
    }
    ensure!(size <= MAX_FILE, "Notebook too large");
    Ok(Some(Plan { scope, cells: affected, outputs, counts, text, changes: replacements }))
}
