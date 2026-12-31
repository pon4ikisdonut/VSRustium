//! Split and join change a single span. Only the source and cell boundary are
//! re-encoded. Keep metadata, unknown numbers and MIME payloads in raw form.
use super::{
    array_layout, member_range, multiline, new_id, retained_members, top_level_tokens, Action,
    MAX_CELL, MAX_FILE,
};
use crate::notebook::patch_cell;
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::collections::HashMap;
use vsr_editor::EditOp;

#[derive(Clone, Copy)]
pub(in crate::notebook) enum Reshape {
    Split(usize),
    Previous,
    Next,
}

pub(super) fn buttons(
    ui: &mut egui::Ui,
    index: usize,
    cells: &[Value],
    cursor: Option<usize>,
    shortcut: Option<Action>,
) -> Option<Reshape> {
    let mut edit = None;
    ui.horizontal_wrapped(|ui| {
        let split = ui
            .add_enabled(cursor.is_some(), egui::Button::new("Split Cell"))
            .on_hover_text(
                "Split at the source cursor. Ctrl+K then Ctrl+Shift+\\ in the source editor.",
            )
            .on_disabled_hover_text("Place the cursor in the source without selecting text.")
            .clicked();
        if split || shortcut == Some(Action::Split) {
            edit = cursor.map(Reshape::Split);
        }
        for (title, key, hint, action, available) in [
            (
                "Join With Previous Cell",
                Action::JoinPrevious,
                "Ctrl+Alt+Shift+J",
                Reshape::Previous,
                index > 0,
            ),
            (
                "Join With Next Cell",
                Action::JoinNext,
                "Ctrl+Alt+J",
                Reshape::Next,
                index + 1 < cells.len(),
            ),
        ] {
            if ui
                .add_enabled(available, egui::Button::new(title))
                .on_hover_text(format!("{hint} in this menu. Join cells of the same type."))
                .clicked()
                || (available && shortcut == Some(key))
            {
                edit = Some(action);
            }
        }
    });
    ui.weak("Join keeps the first ID and removes the second. Clear outputs separately before splitting or joining.");
    edit
}

// The caret is a scalar index in the decoded source, never a JSON byte
// position. A nonempty line's terminator stays with that line, even at CRLF.
fn split_at(source: &str, cursor: usize) -> Result<usize> {
    let at = source
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(source.len()))
        .nth(cursor)
        .context("The cell cursor has moved.")?;
    let (left, right) = source.split_at(at);
    if left.ends_with('\r') && right.starts_with('\n') {
        return Ok(at + 1);
    }
    let eol = if !left.is_empty() && !left.ends_with(['\n', '\r']) {
        if right.starts_with("\r\n") {
            2
        } else {
            usize::from(right.starts_with(['\n', '\r']))
        }
    } else {
        0
    };
    Ok(at + eol)
}

fn source(object: &str, cell: &Value, removed: bool) -> Result<String> {
    const STANDARD: &[&str] =
        &["id", "cell_type", "source", "metadata", "attachments", "outputs", "execution_count"];
    let unknown = retained_members(object, STANDARD)?;
    ensure!(
        matches!(cell["cell_type"].as_str(), Some("code" | "markdown" | "raw")),
        "Select a code, Markdown or raw cell."
    );
    ensure!(
        cell["execution_count"].is_null()
            && cell.get("outputs").is_none_or(|o| o.as_array().is_some_and(Vec::is_empty)),
        "This cell has results. Review and clear its outputs and execution count first."
    );
    if let Some(span) = member_range(object, "metadata")? {
        let fields = retained_members(&object[span], &[])?;
        let metadata = &cell["metadata"];
        ensure!(
            metadata.get("editable").is_none_or(|v| v == true)
                && (!removed || metadata.get("deletable").is_none_or(|v| v == true)),
            "A notebook cell is locked."
        );
        ensure!(
            metadata.get("trusted").is_none_or(|v| v == false),
            "Cannot carry a trust flag into changed source."
        );
        ensure!(
            !removed || fields.is_empty(),
            "The second cell has metadata. Join only when its metadata is empty."
        );
    }
    ensure!(
        !removed || unknown.is_empty(),
        "The second cell has additional fields that cannot be merged."
    );
    if let Some(span) = member_range(object, "attachments")? {
        ensure!(cell["cell_type"] != "code", "Unexpected code cell attachments.");
        retained_members(&object[span], &[])?;
    }
    multiline(&cell["source"], "")
        .filter(|s| s.len() <= MAX_CELL)
        .context("Each cell needs valid source up to 128 KiB.")
}

fn second_half(original: &str, cell: &Value, id: Option<String>, source: &str) -> Result<String> {
    // The first half keeps all metadata, including unique names. Attachments
    // are cell-local, so both halves need them for references to resolve.
    let mut fresh = serde_json::json!({"cell_type":cell["cell_type"],"metadata":{},"source":""});
    if cell["source"].is_array() {
        fresh["source"] = Value::Array(Vec::new());
    }
    if cell["cell_type"] == "code" {
        fresh["execution_count"] = Value::Null;
        fresh["outputs"] = Value::Array(Vec::new());
    }
    if let Some(id) = id {
        fresh["id"] = Value::String(id);
    }
    let mut body =
        patch_cell(&fresh.to_string(), source, None).context("Cannot split this source.")?;
    if let Some(span) = member_range(original, "attachments")? {
        body.insert_str(body.len() - 1, &format!(r#","attachments":{}"#, &original[span]));
    }
    Ok(body)
}

fn attachment(member: &str) -> Result<(String, &str)> {
    let name = top_level_tokens(member).next().context("Missing attachment name")?;
    let value =
        member[name.end..].trim_start().strip_prefix(':').context("Missing attachment data")?;
    Ok((serde_json::from_str(&member[name])?, value.trim_start()))
}

fn append_attachments(left: &mut String, right: &str) -> Result<()> {
    let Some(span) = member_range(right, "attachments")? else { return Ok(()) };
    let other = &right[span];
    let Some(at) = member_range(left, "attachments")? else {
        left.insert_str(left.len() - 1, &format!(r#","attachments":{other}"#));
        return Ok(());
    };
    let existing = retained_members(&left[at.clone()], &[])?
        .into_iter()
        .map(attachment)
        .collect::<Result<HashMap<_, _>>>()?;
    let mut add = String::new();
    for field in retained_members(other, &[])? {
        let (key, value) = attachment(field)?;
        if let Some(previous) = existing.get(&key) {
            ensure!(
                *previous == value,
                "The same attachment name has different data in these cells."
            );
        } else {
            if !existing.is_empty() || !add.is_empty() {
                add.push(',');
            }
            add.push_str(field);
        }
    }
    left.insert_str(at.end - 1, &add);
    Ok(())
}

pub(super) fn edit(
    text: &str,
    book: &Value,
    index: usize,
    action: Reshape,
) -> Result<(EditOp, usize, usize)> {
    ensure!(text.len() <= MAX_FILE, "Notebook too large.");
    member_range(text, "nbformat")?.context("Missing nbformat")?;
    let _ = member_range(text, "nbformat_minor")?;
    let span = member_range(text, "cells")?.context("Missing cells")?;
    let array = &text[span.clone()];
    let layout = array_layout(array)?;
    let cells = book["cells"].as_array().context("Missing cells")?;
    ensure!(layout.items.len() == cells.len() && index < cells.len(), "Cell selection changed.");
    let id = new_id(book, array, &layout, true)?;
    let first = if matches!(action, Reshape::Previous) {
        index.checked_sub(1).context("No previous cell.")?
    } else {
        index
    };
    let range = &layout.items[first].value;
    let left = &array[range.clone()];
    let cell = &cells[first];
    let src = source(left, cell, false)?;
    let (end, value, selected, cursor) = if let Reshape::Split(cursor) = action {
        let (a, b) = src.split_at(split_at(&src, cursor)?);
        let mut value = patch_cell(left, a, None).context("Cannot split this source.")?;
        let from = if first == 0 {
            layout.open + 1
        } else {
            layout.items[first - 1].comma.context("Missing delimiter.")? + 1
        };
        value.push(',');
        value.push_str(&array[from..range.start]);
        value.push_str(&second_half(left, cell, id, b)?);
        (range.end, value, first + 1, 0)
    } else {
        let second = cells.get(first + 1).context("No next cell.")?;
        ensure!(
            cell["cell_type"] == second["cell_type"],
            "Join requires two cells of the same type."
        );
        let other = &layout.items[first + 1].value;
        let right = &array[other.clone()];
        let extra = source(right, second, true)?;
        let sep = if src.is_empty()
            || extra.is_empty()
            || src.ends_with(['\n', '\r'])
            || extra.starts_with(['\n', '\r'])
        {
            ""
        } else if src.contains("\r\n") || extra.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        ensure!(
            src.len() + sep.len() + extra.len() <= MAX_CELL,
            "Joined source would exceed 128 KiB."
        );
        let cursor = src.chars().count() + sep.len();
        let mut value = patch_cell(left, &format!("{src}{sep}{extra}"), None)
            .context("Cannot join this source.")?;
        append_attachments(&mut value, right)?;
        (other.end, value, first, cursor)
    };
    let old = &array[range.start..end];
    ensure!(text.len() - old.len() + value.len() <= MAX_FILE, "Notebook would exceed 4 MiB.");
    let at = text[..span.start + range.start].chars().count();
    Ok((EditOp::new(at, old, value), selected, cursor))
}
