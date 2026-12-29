//! Single-flight requests to the local, explicitly approved Jupyter bridge.
use super::interpreter::{Interpreter, Selection};
use super::MAX_CELL;
use serde::Serialize;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

// 2 MiB of base64 PNG, escaped text, and a bounded number of output records.
const MAX_REPLY: usize = 3 * 1024 * 1024;

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum Request {
    Run { id: u64, source: String },
    Interrupt { id: u64 },
}

#[derive(Clone)]
pub(super) struct Kernel {
    pub(super) input: mpsc::SyncSender<Request>,
    pub(super) results: Arc<Mutex<mpsc::Receiver<Result<Value, String>>>>,
}

fn read_reply(reader: &mut impl BufRead) -> Result<Value, String> {
    let mut line = Vec::new();
    reader
        .take(MAX_REPLY as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(|e| format!("Cannot read Python output: {e}"))?;
    if line.len() > MAX_REPLY {
        return Err("Python reply exceeded 3 MiB. Closing the kernel.".into());
    }
    if !line.ends_with(b"\n") {
        return Err("Python kernel disconnected".into());
    }
    let reply: Value = serde_json::from_slice(&line).map_err(|_| "Invalid Python reply")?;
    if let Some(message) = reply.get("failure").and_then(Value::as_str) {
        return Err(message.chars().take(1024).collect());
    }
    if reply["id"].as_u64().is_none()
        || (reply["cancelled"] != true
            && (!reply["outputs"].is_array()
                || !reply.get("execution_count").is_some_and(|v| v.is_u64() || v.is_null())))
    {
        return Err("Incomplete Python reply".into());
    }
    Ok(reply)
}

impl Kernel {
    fn send(&self, request: Request, fallback: &'static str) -> Result<(), String> {
        self.input.try_send(request).map_err(|_| {
            // A fast interpreter check or spawn failure can close the input
            // before the UI queues its first cell. Keep the worker's reason.
            match self.results.lock().unwrap().try_recv() {
                Ok(Err(message)) => message,
                _ => fallback.to_owned(),
            }
        })
    }

    pub(super) fn start(python: Interpreter, cwd: Option<PathBuf>) -> Self {
        let (input, rx) = mpsc::sync_channel::<Request>(2);
        let (tx, results) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let python = match python.recheck() {
                Ok(path) => path,
                Err(message) => {
                    let _ = tx.send(Err(message.to_owned()));
                    return;
                }
            };
            let mut command = Command::new(python);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x0800_0000);
            }
            command
                .args(["-I", "-u", "-c", include_str!("../notebook_kernel.py")])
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
            let mut stdin = child.stdin.take().expect("piped stdin");
            let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
            // Dropping the last handle closes stdin even during execution.
            std::thread::spawn(move || {
                for request in rx {
                    if serde_json::to_writer(&mut stdin, &request).is_err()
                        || stdin.write_all(b"\n").is_err()
                    {
                        break;
                    }
                }
            });
            loop {
                let reply = read_reply(&mut stdout);
                let failed = reply.is_err();
                if tx.send(reply).is_err() || failed {
                    break;
                }
            }
            drop(stdout);
            let _ = child.wait();
        });
        Self { input, results: Arc::new(Mutex::new(results)) }
    }
}

#[derive(Clone, Copy)]
struct Running {
    id: u64,
    interrupting: bool,
}

#[derive(Clone, Default)]
pub(super) struct Execution {
    pub(super) kernel: Option<Kernel>,
    selection: Selection,
    pub(super) reply: Option<Arc<Value>>,
    running: Option<Running>,
    sequence: u64,
    error: Option<String>,
    notice: Option<&'static str>,
}

impl Execution {
    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub(super) fn leave_cell(&mut self) {
        self.selection.cancel();
        self.reply = None;
        self.error = None;
        self.notice = None;
    }

    fn fail(&mut self, message: String) {
        self.kernel = None;
        self.running = None;
        self.error = Some(message);
        self.notice = None;
        self.selection.cancel();
    }

    fn run(&mut self, code: &str) {
        let Some(kernel) = &self.kernel else { return };
        if self.busy() || code.len() > MAX_CELL {
            return;
        }
        self.sequence += 1;
        let id = self.sequence;
        let command = Request::Run { id, source: code.to_owned() };
        if let Err(message) =
            kernel.send(command, "Cannot send the cell. Closing the Python kernel.")
        {
            self.fail(message);
            return;
        }
        self.running = Some(Running { id, interrupting: false });
        self.error = None;
        self.notice = None;
    }

    pub(super) fn interrupt(&mut self) {
        let (Some(kernel), Some(running)) = (&self.kernel, self.running.as_mut()) else { return };
        if running.interrupting {
            return;
        }
        if let Err(message) = kernel.send(
            Request::Interrupt { id: running.id },
            "Cannot send Interrupt. Closing the Python kernel.",
        ) {
            self.fail(message);
        } else {
            // Keep navigation and new runs disabled until this exact request completes.
            running.interrupting = true;
        }
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        let Some(kernel) = self.kernel.as_ref() else { return };
        let result = kernel.results.lock().unwrap().try_recv();
        match result {
            Ok(Ok(reply)) => {
                if let Some(current) = self.running.filter(|run| reply["id"] == run.id) {
                    self.running = None;
                    if reply["cancelled"] == true {
                        self.notice =
                            Some("Cell interrupted. Kernel ready. Earlier changes may remain.");
                    } else {
                        self.reply = Some(Arc::new(reply));
                        self.notice = current
                            .interrupting
                            .then_some("Cell returned a result despite the interrupt request.");
                    }
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Ok(Err(message)) => self.fail(message),
            Err(mpsc::TryRecvError::Disconnected) => self.fail("Python kernel disconnected".into()),
        }
        if self.kernel.is_some() {
            ctx.request_repaint_after(Duration::from_millis(if self.busy() { 80 } else { 1000 }));
        }
    }

    pub(super) fn prompt_open(&self) -> bool {
        self.selection.open()
    }

    pub(super) fn cancel_prompt(&mut self) {
        self.selection.cancel();
    }

    pub(super) fn prompt(
        &mut self,
        ui: &mut egui::Ui,
        code: &str,
        cwd: Option<&Path>,
    ) -> Option<Interpreter> {
        self.selection.show(ui, cwd, "Trust and Run Locally", |ui| {
            super::interpreter::review_code(ui, code);
        })
    }

    pub(super) fn review_batch(&mut self) {
        self.selection.review();
    }

    pub(super) fn prompt_batch(
        &mut self,
        ui: &mut egui::Ui,
        cwd: Option<&Path>,
        confirm: &str,
        preview: impl FnOnce(&mut egui::Ui),
    ) -> Option<Interpreter> {
        self.selection.show(ui, cwd, confirm, preview)
    }

    pub(super) fn shutdown(&mut self) {
        self.kernel = None;
        self.running = None;
        self.notice = Some("Closing the Python kernel. Run Cell will require approval.");
    }

    pub(super) fn approve(&mut self, python: Interpreter, code: &str, cwd: Option<PathBuf>) {
        self.selection.cancel();
        if self.kernel.is_none() && code.len() <= MAX_CELL {
            self.kernel = Some(Kernel::start(python, cwd));
            self.run(code);
        }
    }

    pub(super) fn request_run(&mut self, code: &str) {
        if self.busy() || self.prompt_open() || code.len() > MAX_CELL {
            return;
        }
        if self.kernel.is_some() {
            self.run(code);
        } else {
            self.selection.review();
        }
    }

    pub(super) fn controls(&mut self, ui: &mut egui::Ui, code: &str) -> bool {
        let valid = code.len() <= MAX_CELL;
        let mut run = false;
        ui.horizontal_wrapped(|ui| {
            if let Some(running) = self.running {
                ui.spinner();
                if running.interrupting {
                    ui.label("Interrupting Python…");
                } else {
                    ui.label("Running Python…");
                    if ui.button("Interrupt").clicked() {
                        self.interrupt();
                    }
                }
            } else {
                run = ui
                    .add_enabled(valid, egui::Button::new("Run Cell"))
                    .on_hover_text("Ctrl+Enter runs in place. Apply Cell keeps the result.")
                    .clicked();
            }
            if self.kernel.is_none() {
                let button = ui.button("Select Python");
                if button.clicked() {
                    self.selection.choose();
                }
                if let Some(path) = self.selection.selected_path() {
                    button.on_hover_text(path.display().to_string());
                }
            }
            self.shutdown_control(ui);
        });
        if !valid {
            ui.colored_label(ui.visuals().error_fg_color, "Cell exceeds 128 KiB.");
        }
        if let Some(message) = self.notice {
            ui.weak(message);
        }
        if self.busy() {
            ui.ctx().request_repaint_after(Duration::from_millis(80));
        }
        run
    }

    pub(super) fn shutdown_control(&mut self, ui: &mut egui::Ui) {
        if self.kernel.is_some() && ui.button("Shut Down Kernel").clicked() {
            self.shutdown();
        }
    }

    pub(super) fn show_status(&self, ui: &mut egui::Ui) {
        if let Some(path) = self.selection.selected_path() {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("Session Python: {}", path.display())).weak(),
                )
                .wrap(),
            );
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            ui.weak("Select a Python interpreter with jupyter_client and ipykernel installed.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn early_launch_failure_survives_a_closed_input_channel() {
        let reason = "Python changed or became unavailable. Select Python again.";
        for worker_first in [true, false] {
            let (input, commands) = mpsc::sync_channel(2);
            let (tx, results) = mpsc::sync_channel(1);
            let kernel = Kernel { input, results: Arc::new(Mutex::new(results)) };
            let mut execution = Execution { kernel: Some(kernel), ..Execution::default() };
            // Cover both schedules without relying on thread timings.
            if !worker_first {
                execution.request_run("print(1)");
                assert!(execution.busy());
            }
            tx.send(Err(reason.into())).unwrap();
            drop(commands);
            drop(tx);
            if worker_first {
                execution.request_run("print(1)");
            }
            execution.poll(&egui::Context::default());
            assert_eq!(execution.error.as_deref(), Some(reason));
            assert!(!execution.busy() && execution.kernel.is_none());
        }
    }

    #[test]
    fn bounded_framing_distinguishes_stale_cancel_and_incomplete_replies() {
        let mut bytes = Cursor::new(b"{\"id\":9,\"cancelled\":true}\n{\"id\":8}\n");
        assert_eq!(read_reply(&mut bytes).unwrap()["id"], 9);
        assert!(read_reply(&mut bytes).is_err());
        assert!(read_reply(&mut Cursor::new(b"{\"id\":1,\"cancelled\":true}")).is_err());
        let mut large = Cursor::new(vec![b'x'; MAX_REPLY + 1024]);
        assert!(read_reply(&mut large).unwrap_err().contains("3 MiB"));
        assert_eq!(large.position(), MAX_REPLY as u64 + 1);
    }
}
