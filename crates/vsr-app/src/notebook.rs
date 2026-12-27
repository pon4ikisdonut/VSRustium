//! Offline nbformat 4 editing. Never evaluate cell content or render active MIME data.
use crate::state::{Overlay, VsrAppState};
use serde_json::Value;

const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_CELL: usize = 128 * 1024;
const MAX_OUTPUT: usize = 32 * 1024;

fn parse(text: &str) -> Option<Value> {
    if text.len() > MAX_FILE {
        return None;
    }
    let book: Value = serde_json::from_str(text).ok()?;
    (book.get("nbformat")?.as_u64()? == 4 && book.get("cells")?.is_array()).then_some(book)
}

fn multiline(value: &Value, sep: &str) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_owned());
    }
    let mut body = String::new();
    for (i, part) in value.as_array()?.iter().enumerate() {
        if i > 0 {
            body.push_str(sep);
        }
        body.push_str(part.as_str()?);
    }
    Some(body)
}

fn outputs(cell: &Value) -> String {
    let mut result = String::new();
    for entry in cell.get("outputs").and_then(Value::as_array).into_iter().flatten() {
        let text = entry
            .get("text")
            .or_else(|| entry.pointer("/data/text~1plain"))
            .and_then(|v| multiline(v, ""))
            .or_else(|| entry.get("traceback").and_then(|v| multiline(v, "\n")));
        result.push_str(text.as_deref().unwrap_or("[No plain text output]"));
        result.push('\n');
        if result.len() > MAX_OUTPUT {
            let mut end = MAX_OUTPUT;
            while !result.is_char_boundary(end) {
                end -= 1;
            }
            result.truncate(end);
            result.push_str("…");
            break;
        }
    }
    result
}

fn update(mut book: Value, index: usize, edited: &str) -> Option<String> {
    if edited.len() > MAX_CELL {
        return None;
    }
    let source = book.get_mut("cells")?.get_mut(index)?.get_mut("source")?;
    *source = if source.is_array() {
        Value::Array(edited.split_inclusive('\n').map(Value::from).collect())
    } else {
        Value::from(edited)
    };
    let mut text = serde_json::to_string_pretty(&book).ok()?;
    text.push('\n');
    (text.len() <= MAX_FILE).then_some(text)
}

#[derive(Clone, Default)]
struct Draft {
    index: usize,
    edited: Option<String>,
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &egui::Context) {
    let id = egui::Id::new(("notebook", state.active_tab, state.active_doc().map(|d| d.version)));
    let mut draft = ctx.data(|d| d.get_temp::<Draft>(id)).unwrap_or_default();
    let mut applied = false;
    let dialog = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 60.).clamp(240., 960.));
        ui.heading("Jupyter Notebook");
        ui.weak("Offline editor · Saved outputs only · Esc discards unapplied edits");
        let close = ui.button("Close").clicked();
        let Some(doc) = state.active_doc_mut() else {
            ui.label("Open a notebook first.");
            return close;
        };
        let Some(book) =
            (doc.buffer.len_bytes() <= MAX_FILE).then(|| parse(&doc.buffer.text())).flatten()
        else {
            ui.label("Expected a Jupyter nbformat 4 document up to 4 MiB.");
            return close;
        };
        let cells = book["cells"].as_array().expect("validated cells");
        if cells.is_empty() {
            ui.label("Empty notebook");
            return close;
        }
        let index = draft.index;
        let cell = &cells[index];
        let source = cell.get("source").and_then(|value| multiline(value, ""));
        let dirty = draft.edited.is_some() && draft.edited != source;
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!dirty && index > 0, egui::Button::new("Previous")).clicked() {
                draft.index -= 1;
            }
            if ui
                .add_enabled(!dirty && index + 1 < cells.len(), egui::Button::new("Next"))
                .clicked()
            {
                draft.index += 1;
            }
            ui.strong(format!(
                "Cell {} of {} · {}",
                index + 1,
                cells.len(),
                cell["cell_type"].as_str().unwrap_or("unknown")
            ));
        });
        if index != draft.index {
            draft.edited = None;
            ctx.request_repaint();
            return close;
        }
        let Some(source) = source.filter(|s| s.len() <= MAX_CELL) else {
            ui.label("Unsupported cell source or larger than 128 KiB.");
            return close;
        };
        let edited = draft.edited.get_or_insert_with(|| source.clone());
        egui::ScrollArea::vertical()
            .id_salt((id, index))
            .max_height((ctx.screen_rect().height() - 225.).max(60.))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(edited)
                        .id_salt((id, index))
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(6)
                        .char_limit(MAX_CELL),
                );
                let out = outputs(cell);
                if !out.is_empty() {
                    ui.separator();
                    ui.strong("Saved output");
                    ui.add(egui::Label::new(egui::RichText::new(out).monospace()).wrap());
                }
            });
        if *edited != source {
            if ui.button("Revert Cell").clicked() {
                *edited = source;
            }
            if ui.button("Apply Cell").clicked() {
                if let Some(text) = update(book, index, edited) {
                    doc.replace_all_text(&text);
                    applied = true;
                } else {
                    ui.label("Cell or notebook exceeds size limit.");
                }
            }
        }
        close
    });
    let close = dialog.inner || dialog.should_close();
    if close || applied {
        ctx.data_mut(|d| d.remove::<Draft>(id));
    }
    if close {
        state.overlay = Overlay::None;
    } else {
        if applied {
            state.invalidate_snippet_session();
            draft.edited = None;
        }
        let next =
            egui::Id::new(("notebook", state.active_tab, state.active_doc().map(|d| d.version)));
        ctx.data_mut(|d| d.insert_temp(next, draft));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn keeps_outputs_and_metadata_after_cell_edit() {
        let mut book = json!({"nbformat":4,"metadata":{"x":1},"cells":[{"source":["a"],"outputs":[{"text":["ab","c"]},{"data":{"text/plain":"ok","text/html":"never"}},{"traceback":["x","y"]}]},{"source":"z"}]});
        let text = update(book.clone(), 0, "猫\n2").unwrap();
        book["cells"][0]["source"] = json!(["猫\n", "2"]);
        assert_eq!(parse(&text).unwrap(), book);
        assert_eq!(outputs(&book["cells"][0]), "abc\nok\nx\ny\n");
    }
    #[test]
    fn bounds_and_invalid_data() {
        assert!(parse("{}").is_none());
        assert!(parse(r#"{"nbformat":3,"cells":[]}"#).is_none());
        assert!(multiline(&json!(["a", 42]), "").is_none());
        let cell = json!({"outputs":[{"text":"猫".repeat(MAX_OUTPUT)}]});
        assert!(outputs(&cell).len() <= MAX_OUTPUT + 3);
    }
}
