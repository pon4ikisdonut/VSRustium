//! Structural edits touch only the selected cells and their delimiter.
//! Keep raw JSON spelling, including unknown MIME data and mixed line endings.
use super::{clear, member_range, MAX_FILE};
use crate::jsonc::array_layout;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use vsr_editor::{Cursor, EditGroup, EditOp, EditorDocument};

#[derive(Clone, Copy)]
pub(super) enum Change {
    Code,
    Markdown,
    Up,
    Down,
    Delete,
}

pub(super) enum Command {
    Structure(Change),
    Clear(Arc<clear::Plan>),
}

impl Command {
    pub(super) fn apply(
        self,
        doc: &mut EditorDocument,
        book: &Value,
        index: usize,
    ) -> Result<usize> {
        match self {
            Self::Structure(change) => {
                let (op, selected) = edit(&doc.buffer.text(), book, index, change)?;
                commit(doc, op);
                Ok(selected)
            }
            Self::Clear(plan) => {
                plan.apply(doc, index)?;
                Ok(index)
            }
        }
    }
}

#[derive(Clone)]
pub(super) enum Menu {
    Actions,
    ConfirmDelete,
    ConfirmClear(Arc<clear::Plan>),
    NothingToClear,
    InvalidOutputs,
    Error,
}

pub(super) fn menu(
    ui: &mut egui::Ui,
    page: &mut Option<Menu>,
    index: usize,
    cells: &[Value],
    doc: &EditorDocument,
) -> Option<Command> {
    let count = cells.len();
    let mut action = None;
    match page.clone()? {
        Menu::Actions => {
            if count == 0 {
                ui.label("Add the first cell");
            } else {
                ui.label(format!("Insert after cell {} of {count}", index + 1));
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("Add Code").clicked() {
                    action = Some(Command::Structure(Change::Code));
                }
                if ui.button("Add Markdown").clicked() {
                    action = Some(Command::Structure(Change::Markdown));
                }
            });
            if count > 0 {
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(index > 0, egui::Button::new("Move Up")).clicked() {
                        action = Some(Command::Structure(Change::Up));
                    }
                    if ui.add_enabled(index + 1 < count, egui::Button::new("Move Down")).clicked() {
                        action = Some(Command::Structure(Change::Down));
                    }
                });
                if ui.button("Delete Cell…").clicked() {
                    *page = Some(Menu::ConfirmDelete);
                }
                let code = cells.get(index).is_some_and(|cell| cell["cell_type"] == "code");
                let scope =
                    if ui.add_enabled(code, egui::Button::new("Clear Cell Outputs…")).clicked() {
                        Some(clear::Scope::Cell(index))
                    } else if ui.button("Clear All Outputs…").clicked() {
                        Some(clear::Scope::All)
                    } else {
                        None
                    };
                if let Some(scope) = scope {
                    *page = Some(match clear::prepare(doc.buffer.text(), cells, scope) {
                        Ok(Some(plan)) => Menu::ConfirmClear(Arc::new(plan)),
                        Ok(None) => Menu::NothingToClear,
                        Err(_) => Menu::InvalidOutputs,
                    });
                }
            }
        }
        Menu::ConfirmDelete => {
            ui.label(format!(
                "Delete cell {} of {count}, including its outputs and metadata?",
                index + 1
            ));
            if ui.button("Delete Cell").clicked() {
                action = Some(Command::Structure(Change::Delete));
            }
        }
        Menu::Error => {
            ui.colored_label(
                ui.visuals().error_fg_color,
                "Cannot change cells. Check duplicate fields, cell IDs and the 4 MiB limit.",
            );
        }
        Menu::ConfirmClear(plan) => {
            if plan.confirm(ui) {
                action = Some(Command::Clear(plan));
            }
        }
        Menu::NothingToClear => {
            ui.label("No outputs or execution counts to clear.");
        }
        Menu::InvalidOutputs => {
            ui.colored_label(
                ui.visuals().error_fg_color,
                "Cannot clear outputs. Check duplicate fields, output data and the 4 MiB limit.",
            );
        }
    }
    if ui.button("Cancel").clicked() {
        *page = None;
        return None;
    }
    ui.weak("Changes go into the document. Undo in the text editor.");
    action
}

fn new_cell(
    book: &Value,
    array: &str,
    layout: &crate::jsonc::ArrayLayout,
    code: bool,
) -> Result<String> {
    let mut cell = if code {
        json!({"cell_type":"code","execution_count":null,"metadata":{},"outputs":[],"source":[]})
    } else {
        json!({"cell_type":"markdown","metadata":{},"source":[]})
    };
    let minor = book
        .get("nbformat_minor")
        .map(|v| v.as_u64().context("Invalid notebook minor version"))
        .transpose()?
        .unwrap_or(0);
    // IDs became required in 4.5. Do not silently upgrade an older schema.
    if minor >= 5 {
        let mut ids = HashSet::new();
        for (i, item) in layout.items.iter().enumerate() {
            if member_range(&array[item.value.clone()], "id")?.is_some() {
                let id = book["cells"][i]["id"].as_str().context("Invalid cell ID")?;
                ensure!(ids.insert(id), "Duplicate cell ID");
            }
        }
        let id = (1..=ids.len() + 1)
            .map(|n| format!("vsr-{n}"))
            .find(|id| !ids.contains(id.as_str()))
            .context("No free cell ID")?;
        cell["id"] = Value::String(id);
    }
    Ok(cell.to_string())
}

pub(super) fn edit(
    text: &str,
    book: &Value,
    index: usize,
    action: Change,
) -> Result<(EditOp, usize)> {
    ensure!(text.len() <= MAX_FILE, "Notebook too large");
    member_range(text, "nbformat")?.context("Missing nbformat")?;
    let _ = member_range(text, "nbformat_minor")?;
    let span = member_range(text, "cells")?.context("Missing cells")?;
    let array = &text[span.clone()];
    let layout = array_layout(array)?;
    let items = &layout.items;
    let count = items.len();
    let cells = book["cells"].as_array().context("Missing cells")?;
    ensure!(cells.len() == count && cells.iter().all(Value::is_object), "Invalid cells");
    ensure!(index < count || (index == 0 && count == 0), "Invalid cell index");
    let (range, value, selected) = match action {
        Change::Code | Change::Markdown => {
            let body = new_cell(book, array, &layout, matches!(action, Change::Code))?;
            if count == 0 {
                let at = layout.open + 1;
                let space = &array[at..layout.close];
                let prefix =
                    if space.contains('\n') { format!("{space}  ") } else { String::new() };
                (at..at, format!("{prefix}{body}"), 0)
            } else {
                let at = items[index].value.end;
                // Match the following object's indentation, or the current
                // object's indentation if appending at the end.
                let sample = (index + 1).min(count - 1);
                let from = if sample == 0 {
                    layout.open + 1
                } else {
                    items[sample - 1].comma.context("Missing comma")? + 1
                };
                let space = &array[from..items[sample].value.start];
                (at..at, format!(",{space}{body}"), index + 1)
            }
        }
        Change::Up | Change::Down => {
            let target = if matches!(action, Change::Up) {
                index.checked_sub(1).context("First cell")?
            } else {
                index + 1
            };
            ensure!(target < count, "Last cell");
            let a = &items[index.min(target)].value;
            let b = &items[index.max(target)].value;
            let value =
                format!("{}{}{}", &array[b.clone()], &array[a.end..b.start], &array[a.clone()]);
            (a.start..b.end, value, target)
        }
        Change::Delete => {
            let current = &items.get(index).context("Empty notebook")?.value;
            let range = if index > 0 {
                items[index - 1].value.end..current.end
            } else if count > 1 {
                current.start..items[1].value.start
            } else {
                current.clone()
            };
            (range, String::new(), index.min(count.saturating_sub(2)))
        }
    };
    ensure!(text.len() - range.len() + value.len() <= MAX_FILE, "Notebook too large");
    let start = text[..span.start + range.start].chars().count();
    Ok((EditOp::new(start, &array[range], value), selected))
}

pub(super) fn commit(doc: &mut EditorDocument, op: EditOp) {
    // replace_all_text normalizes every newline, including untouched cells.
    let cursor = Cursor::collapsed(doc.primary_cursor().head);
    doc.apply_ops(vec![op], vec![cursor], EditGroup::Command);
}
