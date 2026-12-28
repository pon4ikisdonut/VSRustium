//! Single-flight requests to the local, explicitly approved Jupyter bridge.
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

fn interpreter(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured {
        if !path.is_absolute() {
            return None;
        }
        #[cfg(windows)]
        if !path.extension()?.eq_ignore_ascii_case("exe") {
            return None;
        }
        return vsr_lsp::find_in_path(path.to_str()?);
    }
    let candidates =
        if cfg!(windows) { ["python.exe", "python3.exe"] } else { ["python3", "python"] };
    candidates.into_iter().find_map(vsr_lsp::find_in_path)
}

impl Kernel {
    pub(super) fn start(python: std::ffi::OsString, cwd: Option<std::path::PathBuf>) -> Self {
        let (input, rx) = mpsc::sync_channel::<Request>(2);
        let (tx, results) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let Some(python) = interpreter(Some(Path::new(&python))) else {
                let _ = tx.send(Err("The selected Python executable is unavailable.".to_owned()));
                return;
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
    pub(super) confirm: bool,
    executable: Option<PathBuf>,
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
        self.confirm = false;
        self.executable = None;
        self.reply = None;
        self.error = None;
        self.notice = None;
    }

    fn fail(&mut self, message: String) {
        self.kernel = None;
        self.running = None;
        self.error = Some(message);
        self.notice = None;
        self.confirm = false;
    }

    fn run(&mut self, code: &str) {
        let Some(kernel) = &self.kernel else { return };
        if self.busy() || code.len() > MAX_CELL {
            return;
        }
        self.sequence += 1;
        let id = self.sequence;
        let command = Request::Run { id, source: code.to_owned() };
        if kernel.input.try_send(command).is_err() {
            self.fail("Cannot send the cell. Closing the Python kernel.".into());
            return;
        }
        self.running = Some(Running { id, interrupting: false });
        self.error = None;
        self.notice = None;
    }

    fn interrupt(&mut self) {
        let (Some(kernel), Some(running)) = (&self.kernel, self.running.as_mut()) else { return };
        if running.interrupting {
            return;
        }
        if kernel.input.try_send(Request::Interrupt { id: running.id }).is_err() {
            self.fail("Cannot send Interrupt. Closing the Python kernel.".into());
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

    pub(super) fn controls(
        &mut self,
        ui: &mut egui::Ui,
        code: &str,
        cwd: Option<std::path::PathBuf>,
    ) {
        let valid = code.len() <= MAX_CELL;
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
            } else if ui
                .add_enabled(valid && !self.confirm, egui::Button::new("Run Cell"))
                .clicked()
            {
                if self.kernel.is_some() {
                    self.run(code);
                } else {
                    let configured = std::env::var_os("VSRUSTIUM_JUPYTER_PYTHON");
                    self.executable = interpreter(configured.as_deref().map(Path::new));
                    self.confirm = true;
                }
            }
            if self.kernel.is_some() && ui.button("Shut Down Kernel").clicked() {
                self.kernel = None;
                self.running = None;
                self.notice = Some("Closing the Python kernel. Run Cell will require approval.");
            }
        });
        if !valid {
            ui.colored_label(ui.visuals().error_fg_color, "Cell exceeds 128 KiB.");
        }
        if self.confirm {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Only run notebooks you trust. Python code can access your files, network and credentials. This kernel remains active until you close the notebook editor.",
            );
            if let Some(python) = &self.executable {
                ui.label(format!("Python: {python:?}"));
                if let Some(folder) = &cwd {
                    ui.label(format!("Working directory: {folder:?}"));
                }
            } else {
                ui.label("Set VSRUSTIUM_JUPYTER_PYTHON to the absolute path of a Python executable with jupyter_client and ipykernel installed.");
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        valid && self.executable.is_some(),
                        egui::Button::new("Trust and Run Locally"),
                    )
                    .clicked()
                {
                    let Some(python) = self.executable.take() else { return };
                    self.kernel = Some(Kernel::start(python.into_os_string(), cwd));
                    self.confirm = false;
                    self.run(code);
                }
                if ui.button("Cancel").clicked() {
                    self.executable = None;
                    self.confirm = false;
                }
            });
        }
        if let Some(message) = self.notice {
            ui.weak(message);
        }
        if self.busy() {
            ui.ctx().request_repaint_after(Duration::from_millis(80));
        }
    }

    pub(super) fn show_error(&self, ui: &mut egui::Ui) {
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            ui.weak("Set VSRUSTIUM_JUPYTER_PYTHON to a Python interpreter with jupyter_client and ipykernel installed.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn explicit_kernel_path_must_be_absolute_and_executable() {
        assert!(super::interpreter(Some(std::path::Path::new("python"))).is_none());
        assert!(super::interpreter(Some(std::path::Path::new("./python"))).is_none());
        let this = std::env::current_exe().unwrap();
        assert_eq!(super::interpreter(Some(&this)), Some(this));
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
