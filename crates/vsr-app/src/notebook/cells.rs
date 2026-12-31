//! Structural edits touch only the selected cells and their delimiter.
//! Keep raw JSON spelling, including unknown MIME data and mixed line endings.
use super::{clear, keys::Action, member_range, multiline, top_level_tokens, MAX_CELL, MAX_FILE};
use crate::jsonc::array_layout;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use vsr_editor::{Cursor, EditGroup, EditOp, EditorDocument};

mod reshape;
pub(super) use reshape::Reshape;

#[derive(Clone, Copy)]
pub(super) enum Change {
    Code,
    Markdown,
    CopyUp,
    CopyDown,
    Up,
    Down,
    Delete,
}

pub(super) enum Command {
    Structure(Change),
    Clear(Arc<clear::Plan>),
    Reshape(Reshape),
}

impl Command {
    pub(super) fn apply(
        self,
        doc: &mut EditorDocument,
        book: &Value,
        index: usize,
    ) -> Result<(usize, Option<usize>)> {
        match self {
            Self::Structure(change) => {
                let (op, selected) = edit(&doc.buffer.text(), book, index, change)?;
                commit(doc, op);
                Ok((selected, None))
            }
            Self::Clear(plan) => {
                plan.apply(doc, index)?;
                Ok((index, None))
            }
            Self::Reshape(action) => {
                let (op, selected, cursor) =
                    reshape::edit(&doc.buffer.text(), book, index, action)?;
                commit(doc, op);
                Ok((selected, Some(cursor)))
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
    Blocked(String),
    Error,
}

pub(super) fn menu(
    ui: &mut egui::Ui,
    page: &mut Option<Menu>,
    index: usize,
    cells: &[Value],
    doc: &EditorDocument,
    shortcut: Option<Action>,
    cursor: Option<usize>,
) -> Option<Command> {
    let count = cells.len();
    let mut action = None;
    match page.clone()? {
        Menu::Actions => {
            if count == 0 {
                ui.label("Add the first cell");
            } else {
                ui.label(format!("Cell {} of {count} · Add inserts below", index + 1));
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
                    let enabled = cells.get(index).is_some_and(copyable);
                    for (title, hint, change, key) in [
                        ("Copy Cell Up", "Alt+Shift+↑", Change::CopyUp, Action::CopyUp),
                        ("Copy Cell Down", "Alt+Shift+↓", Change::CopyDown, Action::CopyDown),
                    ] {
                        if ui.add_enabled(enabled, egui::Button::new(title))
                            .on_hover_text(format!("{hint} in this menu. Copy without running code or keeping old results."))
                            .on_disabled_hover_text("Select a code, Markdown or raw cell with source up to 128 KiB.")
                            .clicked() || (enabled && shortcut == Some(key))
                        {
                            action = Some(Command::Structure(change));
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(index > 0, egui::Button::new("Move Up")).clicked() {
                        action = Some(Command::Structure(Change::Up));
                    }
                    if ui.add_enabled(index + 1 < count, egui::Button::new("Move Down")).clicked() {
                        action = Some(Command::Structure(Change::Down));
                    }
                    if ui.button("Delete Cell…").clicked() {
                        *page = Some(Menu::ConfirmDelete);
                    }
                });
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
                if let Some(edit) = reshape::buttons(ui, index, cells, cursor, shortcut) {
                    action = Some(Command::Reshape(edit));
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
        Menu::Blocked(message) => {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
        Menu::Error => {
            ui.colored_label(
                ui.visuals().error_fg_color,
                "Cannot change cells. Check metadata, duplicate fields, cell IDs and the 4 MiB limit.",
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

fn new_cell(code: bool, id: Option<String>) -> String {
    let mut cell = if code {
        json!({"cell_type":"code","execution_count":null,"metadata":{},"outputs":[],"source":[]})
    } else {
        json!({"cell_type":"markdown","metadata":{},"source":[]})
    };
    if let Some(id) = id {
        cell["id"] = Value::String(id);
    }
    cell.to_string()
}

fn new_id(
    book: &Value,
    array: &str,
    layout: &crate::jsonc::ArrayLayout,
    validate: bool,
) -> Result<Option<String>> {
    let minor = book
        .get("nbformat_minor")
        .map(|v| v.as_u64().context("Invalid notebook minor version"))
        .transpose()?
        .unwrap_or(0);
    // IDs became required in 4.5. Do not silently upgrade an older schema.
    if minor >= 5 || validate {
        let mut ids = HashSet::new();
        for (i, item) in layout.items.iter().enumerate() {
            if member_range(&array[item.value.clone()], "id")?.is_some() {
                let id = book["cells"][i]["id"].as_str().context("Invalid cell ID")?;
                if validate {
                    ensure!(
                        (1..=64).contains(&id.len())
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
                        "Invalid cell ID"
                    );
                }
                ensure!(ids.insert(id), "Duplicate cell ID");
            } else if validate && minor >= 5 {
                anyhow::bail!("An nbformat 4.5 or newer cell is missing its ID.");
            }
        }
        if minor < 5 {
            return Ok(None);
        }
        let id = (1..=ids.len() + 1)
            .map(|n| format!("vsr-{n}"))
            .find(|id| !ids.contains(id.as_str()))
            .context("No free cell ID")?;
        return Ok(Some(id));
    }
    Ok(None)
}

fn copyable(cell: &Value) -> bool {
    matches!(cell["cell_type"].as_str(), Some("code" | "markdown" | "raw"))
        && multiline(&cell["source"], "").is_some_and(|s| s.len() <= MAX_CELL)
}

// Keep source arrays, attachment payloads and unknown numeric values in
// their original spelling. The enclosing document has passed strict JSON parsing.
fn retained_members<'a>(object: &'a str, omit: &[&str]) -> Result<Vec<&'a str>> {
    let mut tokens = top_level_tokens(object);
    let open = tokens.next().context("Missing object")?;
    ensure!(&object[open] == "{", "Expected object");
    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    while let Some(name) = tokens.next() {
        if &object[name.clone()] == "}" {
            break;
        }
        let key = serde_json::from_str::<String>(&object[name.clone()])?;
        let value = tokens.nth(1).context("Missing field value")?;
        if !omit.contains(&key.as_str()) {
            kept.push(&object[name.start..value.end]);
        }
        ensure!(seen.insert(key), "Duplicate cell or metadata field");
        let separator = tokens.next().context("Missing separator")?;
        if &object[separator] == "}" {
            break;
        }
    }
    Ok(kept)
}

fn copy_cell(object: &str, cell: &Value, id: Option<String>) -> Result<String> {
    ensure!(copyable(cell), "Unsupported cell source");
    let mut body =
        retained_members(object, &["id", "metadata", "outputs", "execution_count"])?.join(",");
    let code = cell["cell_type"] == "code";
    let metadata = member_range(object, "metadata")?.map_or("{}", |span| &object[span]);
    // Notebook cell names are expected to be unique. Never transfer trust
    // or timestamps and identifiers belonging to an earlier execution.
    let omit: &[&str] = if code {
        &[
            "name",
            "trusted",
            "execution",
            "execution_count",
            "ExecuteTime",
            "executionInfo",
            "outputId",
        ]
    } else {
        &["name", "trusted"]
    };
    let metadata = retained_members(metadata, omit)?.join(",");
    body.push_str(&format!(r#","metadata":{{{metadata}}}"#));
    if code {
        body.push_str(r#","outputs":[],"execution_count":null"#);
    }
    if let Some(id) = id {
        body.push_str(&format!(r#","id":"{id}""#));
    }
    Ok(format!("{{{body}}}"))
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
        Change::Code | Change::Markdown | Change::CopyUp | Change::CopyDown => {
            let id = new_id(book, array, &layout, false)?;
            let body = if matches!(action, Change::CopyUp | Change::CopyDown) {
                let item = items.get(index).context("Empty notebook")?;
                copy_cell(&array[item.value.clone()], &cells[index], id)?
            } else {
                new_cell(matches!(action, Change::Code), id)
            };
            if count == 0 {
                let at = layout.open + 1;
                let space = &array[at..layout.close];
                let prefix =
                    if space.contains('\n') { format!("{space}  ") } else { String::new() };
                (at..at, format!("{prefix}{body}"), 0)
            } else {
                let before = matches!(action, Change::CopyUp);
                // Match the following object's indentation, or the current
                // object's indentation if appending at the end.
                let sample = if before { index } else { (index + 1).min(count - 1) };
                let from = if sample == 0 {
                    layout.open + 1
                } else {
                    items[sample - 1].comma.context("Missing comma")? + 1
                };
                let space = &array[from..items[sample].value.start];
                if before {
                    let at = items[index].value.start;
                    (at..at, format!("{body},{space}"), index)
                } else {
                    let at = items[index].value.end;
                    (at..at, format!(",{space}{body}"), index + 1)
                }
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
