//! nbformat 4 editing and opt-in local Python execution with text-only output.
use crate::state::{Overlay, VsrAppState};
use serde_json::Value;
use std::sync::{mpsc, Arc, Mutex};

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
            result.push('…');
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

#[derive(Clone)]
struct Kernel {
    input: mpsc::Sender<String>,
    results: Arc<Mutex<mpsc::Receiver<Result<Value, String>>>>,
}

impl Kernel {
    fn start(python: std::ffi::OsString, cwd: Option<std::path::PathBuf>) -> Self {
        let (input, rx) = mpsc::channel::<String>();
        let (tx, results) = mpsc::channel();
        std::thread::spawn(move || {
            use std::{
                io::{BufRead, BufReader, Write},
                process::{Command, Stdio},
            };
            let mut command = Command::new(python);
            command
                .args(["-I", "-u", "-c", include_str!("notebook_kernel.py")])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            if let Some(folder) = cwd {
                command.current_dir(folder);
            }
            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(err) => {
                    let _ = tx.send(Err(format!("Cannot start Python: {err}")));
                    return;
                }
            };
            let mut stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            // Dropping the last handle closes stdin even during execution.
            std::thread::spawn(move || {
                for source in rx {
                    if writeln!(stdin, "{}", Value::String(source)).is_err() {
                        break;
                    }
                }
            });
            for line in BufReader::new(stdout).lines() {
                let Some(reply) =
                    line.ok().and_then(|line| serde_json::from_str::<Value>(&line).ok())
                else {
                    break;
                };
                if let Some(message) = reply.get("failure").and_then(Value::as_str) {
                    let _ = tx.send(Err(message.to_owned()));
                    break;
                }
                if tx.send(Ok(reply)).is_err() {
                    break;
                }
            }
            let _ = child.wait();
        });
        Self { input, results: Arc::new(Mutex::new(results)) }
    }
}

fn apply_result(
    mut book: Value,
    index: usize,
    edited: &str,
    reply: Option<&Value>,
) -> Option<String> {
    if let Some(reply) = reply {
        let cell = book.get_mut("cells")?.get_mut(index)?;
        cell["execution_count"] = reply.get("execution_count")?.clone();
        cell["outputs"] = reply.get("outputs")?.clone();
    }
    update(book, index, edited)
}

#[derive(Clone, Default)]
struct Execution {
    kernel: Option<Kernel>,
    confirm: bool,
    busy: bool,
    reply: Option<Value>,
    error: Option<String>,
}

impl Execution {
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(kernel) = self.kernel.as_ref() else { return };
        let result = kernel.results.lock().unwrap().try_recv();
        match result {
            Ok(Ok(reply)) => {
                self.reply = Some(reply);
                self.busy = false;
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(if self.busy {
                    80
                } else {
                    1000
                }))
            }
            other => {
                self.error = Some(match other {
                    Ok(Err(e)) => e,
                    _ => "Python kernel disconnected".into(),
                });
                self.busy = false;
                self.kernel = None;
            }
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui, code: &str, cwd: Option<std::path::PathBuf>) {
        let mut run = false;
        ui.horizontal_wrapped(|ui| {
            if self.busy {
                ui.spinner();
                ui.label("Running Python…");
            } else if ui.button("Run Cell").clicked() {
                if self.kernel.is_some() {
                    run = true;
                } else {
                    self.confirm = true;
                }
            }
            if self.kernel.is_some() && ui.button("Shut Down Kernel").clicked() {
                self.kernel = None;
                self.busy = false;
            }
        });
        if self.confirm {
            ui.colored_label(ui.visuals().warn_fg_color,"Only run notebooks you trust. Python code can access your files, network and credentials. This kernel remains active until you close the notebook editor.");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Trust and Run Locally").clicked() {
                    let python = std::env::var_os("VSRUSTIUM_JUPYTER_PYTHON")
                        .unwrap_or_else(|| "python3".into());
                    self.kernel = Some(Kernel::start(python, cwd));
                    self.confirm = false;
                    run = true;
                }
                if ui.button("Cancel").clicked() {
                    self.confirm = false;
                }
            });
        }
        if run {
            self.error = None;
            self.busy = self.kernel.as_ref().unwrap().input.send(code.to_owned()).is_ok();
            ui.ctx().request_repaint();
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            ui.weak("Set VSRUSTIUM_JUPYTER_PYTHON to a Python interpreter with jupyter_client and ipykernel installed.");
        }
    }
}

#[derive(Clone, Default)]
struct Draft {
    exec: Execution,
    index: usize,
    edited: Option<String>,
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &egui::Context) {
    let id = egui::Id::new(("notebook", state.active_tab, state.active_doc().map(|d| d.version)));
    // A changed document must never inherit trust or retain an old live kernel.
    let slot = egui::Id::new("notebook-draft");
    let mut draft = ctx
        .data(|d| d.get_temp::<(egui::Id, Draft)>(slot))
        .filter(|(binding, _)| *binding == id)
        .map(|(_, draft)| draft)
        .unwrap_or_default();
    draft.exec.poll(ctx);
    let mut applied = false;
    let dialog = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 60.).clamp(240., 960.));
        ui.heading("Jupyter Notebook");
        ui.weak(
            "Apply Cell keeps edits and results in the document · Esc discards unapplied changes",
        );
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
        let dirty = draft.exec.busy
            || draft.exec.reply.is_some()
            || (draft.edited.is_some() && draft.edited != source);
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
            draft.exec.confirm = false;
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
            .max_height((ctx.screen_rect().height() - 265.).max(60.))
            .show(ui, |ui| {
                if ui
                    .add_enabled(
                        !draft.exec.busy,
                        egui::TextEdit::multiline(edited)
                            .id_salt((id, index))
                            .code_editor()
                            .desired_width(f32::INFINITY)
                            .desired_rows(6)
                            .char_limit(MAX_CELL),
                    )
                    .changed()
                {
                    draft.exec.reply = None;
                }
                if cell["cell_type"] == "code" {
                    draft.exec.controls(
                        ui,
                        edited,
                        doc.path.as_deref().and_then(|p| p.parent()).map(|p| p.to_owned()),
                    );
                }
                let out = outputs(draft.exec.reply.as_ref().unwrap_or(cell));
                if !out.is_empty() {
                    ui.separator();
                    ui.strong(if draft.exec.reply.is_some() {
                        "Execution output"
                    } else {
                        "Saved output"
                    });
                    ui.add(egui::Label::new(egui::RichText::new(out).monospace()).wrap());
                }
            });
        if !draft.exec.busy && (*edited != source || draft.exec.reply.is_some()) {
            if ui.button("Revert Cell").clicked() {
                *edited = source;
                draft.exec.reply = None;
            }
            if ui.button("Apply Cell").clicked() {
                if let Some(text) = apply_result(book, index, edited, draft.exec.reply.as_ref()) {
                    draft.exec.reply = None;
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
    if close {
        ctx.data_mut(|d| d.remove::<(egui::Id, Draft)>(slot));
        state.overlay = Overlay::None;
    } else {
        if applied {
            state.invalidate_snippet_session();
            draft.edited = None;
        }
        let next =
            egui::Id::new(("notebook", state.active_tab, state.active_doc().map(|d| d.version)));
        ctx.data_mut(|d| d.insert_temp(slot, (next, draft)));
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
    fn applies_execution_without_losing_metadata() {
        let book = json!({"nbformat":4,"cells":[{"source":"x","metadata":{"id":1}}]});
        let reply = json!({"outputs":[{"text":"42"}],"execution_count":2});
        let result = parse(&apply_result(book, 0, "42", Some(&reply)).unwrap()).unwrap();
        assert_eq!(result["cells"][0]["metadata"]["id"], 1);
        assert_eq!(result["cells"][0]["execution_count"], 2);
        assert_eq!(outputs(&result["cells"][0]), "42\n");
    }
    #[test]
    fn local_kernel_when_configured() {
        let Some(python) = std::env::var_os("VSRUSTIUM_TEST_JUPYTER_PYTHON") else { return };
        let kernel = Kernel::start(python, None);
        let run = |code: &str| {
            kernel.input.send(code.to_owned()).unwrap();
            kernel
                .results
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(30))
                .unwrap()
                .unwrap()
        };
        assert_eq!(run("x=41")["execution_count"], 1);
        assert_eq!(outputs(&run("x+1")).trim(), "42");
        assert!(outputs(&run("1/0")).contains("ZeroDivisionError"));
        assert!(outputs(&run("print(x)")).contains("41"));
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
