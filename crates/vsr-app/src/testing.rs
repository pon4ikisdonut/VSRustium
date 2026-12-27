//! Opt-in local test discovery and execution. Both discovery providers execute project code.
use crate::state::{Overlay, VsrAppState};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::oneshot;

const PYTHON: &str = r#"
import sys,unittest
def cases(suite):
    for case in suite:
        if isinstance(case,unittest.TestSuite):
            yield from cases(case)
        else:
            yield case
loader=unittest.TestLoader()
suite=loader.discover('.')
if loader.errors:
    sys.exit('\n'.join(loader.errors))
if sys.argv[1]=='list':
    for case in cases(suite):
        print('VSR:list:'+case.id())
    sys.exit()
if sys.argv[1]=='one':
    suite=unittest.TestSuite(case for case in cases(suite) if case.id()==sys.argv[2])
    if not suite.countTestCases():
        sys.exit('Test not found. Discover again.')
class Results(unittest.TextTestResult):
    def stopTest(self,test):
        super().stopTest(test)
        status='failed' if any(t is test for t,_ in self.errors+self.failures) or test in self.unexpectedSuccesses else 'skipped' if any(t is test for t,_ in self.skipped+self.expectedFailures) else 'passed'
        print('\nVSR:'+status+':'+test.id(),flush=True)
result=unittest.TextTestRunner(verbosity=2,resultclass=Results).run(suite)
sys.exit(not result.wasSuccessful())
"#;

#[derive(Clone, Copy, PartialEq, Default)]
enum Provider {
    #[default]
    Rust,
    Python,
}

#[derive(Clone)]
enum Action {
    Discover,
    All,
    One(String),
}

impl Provider {
    fn command(self, action: &Action) -> Command {
        match self {
            Self::Rust => {
                let mut cmd = Command::new("cargo");
                cmd.args(["test", "--workspace", "--color", "never", "--"]);
                match action {
                    Action::Discover => cmd.arg("--list"),
                    Action::All => cmd.arg("--show-output"),
                    Action::One(name) => cmd.args(["--exact", "--", name]),
                };
                cmd
            }
            Self::Python => {
                let mut cmd = Command::new(if cfg!(windows) { "python" } else { "python3" });
                cmd.args(["-u", "-c", PYTHON]);
                match action {
                    Action::Discover => cmd.arg("list"),
                    Action::All => cmd.arg("all"),
                    Action::One(name) => cmd.args(["one", name]),
                };
                cmd
            }
        }
    }

    fn result(self, line: &str, discover: bool) -> Option<(&str, &'static str)> {
        let (name, status) = match self {
            Self::Rust if discover => (line.strip_suffix(": test")?, "ready"),
            Self::Rust => line.strip_prefix("test ")?.rsplit_once(" ... ")?,
            Self::Python => {
                let (status, name) = line.strip_prefix("VSR:")?.split_once(':')?;
                if discover != (status == "list") {
                    return None;
                }
                (name, status)
            }
        };
        let status = match status {
            "list" | "ready" => "Ready",
            "ok" | "passed" => "Passed",
            "FAILED" | "failed" => "Failed",
            "skipped" | "ignored" => "Skipped",
            _ if status.starts_with("ignored, ") => "Skipped",
            _ => return None,
        };
        (!name.is_empty()).then_some((name, status))
    }
}

const CAP: usize = 512 * 1024;
async fn drain(mut stream: impl AsyncRead + Unpin) -> std::io::Result<String> {
    let mut buf = [0; 8192];
    let mut bytes = Vec::new();
    let mut truncated = false;
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let keep = n.min(CAP - bytes.len());
        bytes.extend_from_slice(&buf[..keep]);
        truncated |= keep < n;
    }
    let mut result = String::from_utf8_lossy(&bytes).into_owned();
    if truncated {
        result.push_str("\nOutput truncated. Some test results may be missing.");
    }
    Ok(result)
}

async fn execute(
    mut cmd: Command,
    root: &Path,
    mut cancel: oneshot::Receiver<()>,
) -> std::io::Result<(&'static str, String)> {
    cmd.current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let wait = async {
        let (exit, out, err) = tokio::try_join!(child.wait(), drain(stdout), drain(stderr))?;
        Ok((if exit.success() { "Finished" } else { "Failed" }, format!("{out}\n{err}")))
    };
    tokio::select! {
        result=wait=>result,
        _=&mut cancel=>{
            if let Some(pid)=child.id(){
                #[cfg(unix)]
                let _=Command::new("/bin/kill").args(["-KILL","--",&format!("-{pid}")]).status().await;
                #[cfg(windows)]
                let _=Command::new("taskkill").args(["/T","/F","/PID",&pid.to_string()]).status().await;
            }
            let _=child.kill().await;
            Ok(("Cancelled",String::new()))
        }
    }
}

#[derive(Default)]
struct Explorer {
    root: PathBuf,
    provider: Provider,
    trusted: bool,
    in_container: bool,
    filter: String,
    tests: BTreeMap<String, &'static str>,
    selected: Option<String>,
    last: Option<Action>,
    status: &'static str,
    output: String,
    cancel: Option<oneshot::Sender<()>>,
    result: Option<oneshot::Receiver<(&'static str, String)>>,
}

impl Explorer {
    fn start(&mut self, app: &VsrAppState, ctx: &egui::Context, action: Action) {
        if !self.trusted || self.result.is_some() || app.active_root() != Some(&self.root) {
            return;
        }
        let cmd = self.provider.command(&action);
        let cmd = if self.in_container {
            let mut inside = Command::new("devcontainer");
            inside.arg("exec").arg("--workspace-folder").arg(&self.root);
            let cli = cmd.as_std();
            inside
                .arg(if matches!(self.provider, Provider::Python) { "python3" } else { "cargo" })
                .args(cli.get_args());
            inside
        } else {
            cmd
        };
        match &action {
            Action::Discover => {
                self.selected = None;
                self.tests.clear();
            }
            Action::All => self.tests.values_mut().for_each(|s| *s = "Ready"),
            Action::One(name) => {
                self.tests.insert(name.clone(), "Ready");
            }
        }
        let (cancel, rx) = oneshot::channel();
        let (tx, result) = oneshot::channel();
        self.cancel = Some(cancel);
        self.result = Some(result);
        self.status =
            if matches!(action, Action::Discover) { "Discovering…" } else { "Running…" };
        self.last = Some(action);
        self.output.clear();
        let root = self.root.clone();
        let ctx = ctx.clone();
        app.runtime.spawn(async move {
            let report = execute(cmd, &root, rx)
                .await
                .unwrap_or_else(|e| ("Could not run tests", e.to_string()));
            let _ = tx.send(report);
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        let Some(result) = &mut self.result else {
            return;
        };
        let (status, output) = match result.try_recv() {
            Ok(reply) => reply,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(_) => ("Worker stopped", String::new()),
        };
        self.result = None;
        self.cancel = None;
        self.status = status;
        self.output = output;
        let discover = matches!(self.last, Some(Action::Discover));
        for line in self.output.lines() {
            if let Some((name, result)) = self.provider.result(line, discover) {
                let row = self.tests.entry(name.to_owned()).or_insert(result);
                if *row != "Failed" {
                    *row = result;
                }
            }
        }
        if let Some(Action::One(name)) = &self.last {
            if self.tests.get(name) == Some(&"Ready") {
                self.tests.insert(name.clone(), "No result");
            }
        }
    }

    fn stop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }
}

pub(crate) fn sidebar(state: &mut VsrAppState, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    render(state, &ctx, Some(ui));
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &egui::Context) {
    render(state, ctx, None);
}
fn render(state: &mut VsrAppState, ctx: &egui::Context, panel: Option<&mut egui::Ui>) {
    let id = egui::Id::new("test-explorer");
    let stored = ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Explorer>>>(id).clone());
    let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
    if state.active_root() != Some(&model.root) {
        model.stop();
        *model = Explorer {
            root: state.active_root().cloned().unwrap_or_default(),
            ..Explorer::default()
        };
    }
    model.poll();
    if let Some(ui) = panel {
        let close = egui::ScrollArea::vertical()
            .id_salt("testing-side")
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(8.)
                    .show(ui, |ui| draw(ui, state, ctx, &mut model))
                    .inner
            })
            .inner;
        if close {
            model.stop();
            model.trusted = false;
            state.sidebar_visible = false;
        }
        return;
    }
    let dialog = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 70.).clamp(240., 960.));
        draw(ui, state, ctx, &mut model)
    });
    if dialog.inner || dialog.should_close() {
        model.stop();
        model.trusted = false;
        state.overlay = Overlay::None;
    }
}

fn draw(ui: &mut egui::Ui, state: &VsrAppState, ctx: &egui::Context, model: &mut Explorer) -> bool {
    let close = ui
        .horizontal(|ui| {
            ui.heading("Test Explorer");
            ui.button("Close").clicked()
        })
        .inner;
    if state.active_root().is_none() {
        ui.label("Open a workspace folder first.");
        return close;
    }
    let busy = model.result.is_some();
    let mut provider = model.provider;
    ui.label(model.root.display().to_string());
    ui.add_enabled_ui(!busy, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut provider, Provider::Rust, "Rust · Cargo");
            ui.selectable_value(&mut provider, Provider::Python, "Python · unittest");
        });
        if provider != model.provider {
            *model = Explorer { root: model.root.clone(), provider, ..Explorer::default() };
        }
        if ui.checkbox(&mut model.in_container, "Run in Dev Container").changed() {
            model.trusted = false;
            model.selected = None;
            model.tests.clear();
            model.output.clear();
            model.last = None;
        }
        ui.checkbox(
            &mut model.trusted,
            "I trust this folder. Discovery and tests run project code.",
        );
    });
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        let enabled = model.trusted && !busy;
        if ui.add_enabled(enabled, egui::Button::new("Discover")).clicked() {
            action = Some(Action::Discover);
        }
        if ui.add_enabled(enabled, egui::Button::new("Run All")).clicked() {
            action = Some(Action::All);
        }
        if ui
            .add_enabled(enabled && model.selected.is_some(), egui::Button::new("Run Selected"))
            .clicked()
        {
            action = model.selected.clone().map(Action::One);
        }
        if ui.add_enabled(enabled && model.last.is_some(), egui::Button::new("Rerun")).clicked() {
            action = model.last.clone();
        }
        if ui.add_enabled(busy, egui::Button::new("Cancel")).clicked() {
            model.stop();
        }
        ui.strong(model.status);
    });
    if let Some(action) = action {
        model.start(state, ctx, action);
    }
    ui.add(egui::TextEdit::singleline(&mut model.filter).hint_text("Filter tests"));
    let filter = model.filter.to_lowercase();
    let tests: Vec<_> = model
        .tests
        .iter()
        .filter(|(name, _)| filter.is_empty() || name.to_lowercase().contains(&filter))
        .collect();
    let mut selected = None;
    let height = ((ctx.screen_rect().height() - 300.) * 0.5).max(64.);
    ui.label(format!("{} of {} tests", tests.len(), model.tests.len()));
    egui::ScrollArea::vertical().id_salt("tests").max_height(height).show_rows(
        ui,
        ui.text_style_height(&egui::TextStyle::Body),
        tests.len(),
        |ui, range| {
            for &(name, status) in &tests[range] {
                if ui
                    .add(
                        egui::Button::new(format!("{status}   {name}"))
                            .selected(model.selected.as_ref() == Some(name))
                            .truncate(),
                    )
                    .on_hover_text(name)
                    .clicked()
                {
                    selected = Some(name.clone());
                }
            }
        },
    );
    if selected.is_some() {
        model.selected = selected;
    }
    ui.separator();
    ui.strong("Output");
    egui::ScrollArea::both().id_salt("test-output").max_height(height).show(ui, |ui| {
        ui.monospace(&model.output);
    });
    close
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_test_names_and_statuses() {
        assert_eq!(Provider::Rust.result("a::test: test", true), Some(("a::test", "Ready")));
        assert_eq!(
            Provider::Rust.result("test lib::case ... FAILED", false),
            Some(("lib::case", "Failed"))
        );
        assert_eq!(
            Provider::Python.result("VSR:passed:test.A.b", false),
            Some(("test.A.b", "Passed"))
        );
        assert_eq!(Provider::Python.result("VSR:list:test.A.b", false), None);
    }
    #[tokio::test]
    async fn python_discovery_and_selection() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("test_pair.py"),"import unittest\nclass Pair(unittest.TestCase):\n def test_ok(self): pass\n def test_bad(self): self.fail()\n").unwrap();
        for (action, expected, marker) in [
            (Action::Discover, "Finished", "VSR:list:test_pair.Pair.test_bad"),
            (
                Action::One("test_pair.Pair.test_ok".into()),
                "Finished",
                "VSR:passed:test_pair.Pair.test_ok",
            ),
            (Action::All, "Failed", "VSR:failed:test_pair.Pair.test_bad"),
        ] {
            let (_send, rx) = oneshot::channel();
            let result = execute(Provider::Python.command(&action), dir.path(), rx).await;
            if result.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
                return;
            }
            let (status, output) = result.unwrap();
            assert_eq!(status, expected, "{output}");
            assert!(output.contains(marker), "{output}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_returns_before_natural_exit() {
        let (tx, rx) = oneshot::channel();
        let mut command = Command::new("sleep");
        command.arg("60");
        tx.send(()).unwrap();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            execute(command, Path::new("."), rx),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.0, "Cancelled");
    }
    #[tokio::test]
    async fn cargo_discovers_and_runs_exact_test() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname='test_fixture'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/lib.rs"),
            "#[test] fn alpha(){} #[test] fn alpha_bad(){panic!()}",
        )
        .unwrap();
        for (action, marker) in [
            (Action::Discover, "alpha_bad: test"),
            (Action::One("alpha".into()), "test alpha ... ok"),
        ] {
            let (_tx, rx) = oneshot::channel();
            let mut cmd = Provider::Rust.command(&action);
            cmd.env("CARGO_TARGET_DIR", dir.path().join("target")).env("CARGO_NET_OFFLINE", "true");
            let (status, out) = execute(cmd, dir.path(), rx).await.unwrap();
            assert_eq!(status, "Finished", "{out}");
            assert!(out.contains(marker), "{out}");
        }
    }
}
