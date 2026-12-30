//! Background execution. All provider and target names are separate argv entries.
mod measured;
pub(super) mod node;

use super::{cargo, current, Action, Case, Cases, Provider, Status, Target, TestId};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::oneshot;

const PYTHON: &str = include_str!("python.py");
type CargoBatch = Option<Arc<cargo::CargoTarget>>;
const CAP: usize = 512 * 1024;
const MAX_CASES: usize = 25_000;
const RESULT_BUDGET: usize = 4 * 1024 * 1024;
const METADATA_CAP: usize = 8 * 1024 * 1024;
const ARGV_BUDGET: usize = 8 * 1024;
const TRUNCATED: &str = "\nOutput truncated. Some test results may be missing.\n";

pub(super) struct Runner {
    pub root: PathBuf,
    pub provider: Provider,
    pub in_container: bool,
    pub route: Option<crate::containers::Route>,
    pub python: String,
}

#[derive(Default)]
pub(super) struct Report {
    pub status: &'static str,
    pub elapsed: Option<std::time::Duration>,
    pub output: String,
    pub tests: Cases,
    pub incomplete: bool,
    pub on_save: bool,
    pub coverage: Option<Result<super::coverage::Report, String>>,
    pub adapter_index: Option<Arc<super::adapter::Index>>,
    pub node_calls: BTreeMap<TestId, node::discovery::Call>,
}

impl Report {
    fn append(&mut self, text: &str) {
        let space = (2 * CAP).saturating_sub(self.output.len());
        self.incomplete |= space < text.len();
        self.output.push_str(&text[..vsr_syntax::floor_char_boundary(text, space.min(text.len()))]);
    }

    fn python_output(&mut self, stdout: &str, discover: bool) {
        #[derive(Deserialize)]
        struct Event {
            name: String,
            #[serde(flatten)]
            case: Case,
        }

        for line in stdout.lines() {
            if let Some(record) = line
                .strip_prefix("VSR:")
                .and_then(|line| serde_json::from_str::<Event>(line).ok())
                .filter(|e| !e.name.is_empty() && (e.case.status == Status::Ready) == discover)
            {
                let id = TestId { target: Target::Python, name: record.name.into() };
                let mut case = record.case;
                let duplicate = self.tests.contains_key(&id);
                case.python_duplicate = duplicate;
                self.tests.insert(id, case);
                if duplicate && discover {
                    self.incomplete = true;
                    self.append(
                        "Ambiguous Python test IDs. Use unique names and Discover again.\n",
                    );
                }
            } else if !line.is_empty() {
                self.append(line);
                self.append("\n");
            }
        }
    }
}

impl Runner {
    fn command(&self, program: &str) -> io::Result<Command> {
        let mut cmd = if self.in_container {
            crate::containers::exec(&self.root, self.route.as_ref(), program)?
        } else {
            Command::new(program)
        };
        #[cfg(test)]
        if self.provider == Provider::Rust && !self.in_container {
            // Cargo resolves this against the fixture's working directory.
            // An absolute canonical Windows path passes the \\?\ prefix to
            // GNU ld, which loses the object paths during test discovery.
            cmd.env("CARGO_TARGET_DIR", "target").env("CARGO_NET_OFFLINE", "true");
        }
        cmd.stdin(Stdio::null());
        Ok(cmd)
    }

    fn test_command(
        &self,
        target: &CargoBatch,
        discover: bool,
        names: &[&str],
    ) -> io::Result<Command> {
        if let Some(target) = target {
            let mut cmd = self.command("cargo")?;
            target.configure(&mut cmd);
            if discover {
                cmd.arg("--list");
            } else if names.is_empty() {
                cmd.arg("--show-output");
            } else {
                if !target.is_doc() {
                    cmd.arg("--exact");
                }
                cmd.arg("--").args(names);
            }
            return Ok(cmd);
        }
        let mut cmd =
            self.command(if self.in_container { "python3" } else { self.python.trim() })?;
        let provider = if self.provider == Provider::Pytest { "pytest" } else { "unittest" };
        cmd.args([
            "-u",
            "-X",
            "utf8",
            "-c",
            PYTHON,
            provider,
            if discover { "list" } else { "run" },
        ]);
        cmd.args(names);
        Ok(cmd)
    }

    pub async fn run(self, action: Action, mut cancel: oneshot::Receiver<()>) -> Report {
        let started = std::time::Instant::now();
        let mut report = Report { status: "Finished", ..Report::default() };
        match self.run_inner(&action, &mut cancel, &mut report).await {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                report.tests.clear();
                report.coverage = None;
                report.status = "Cancelled";
            }
            Err(e) => {
                report.tests.clear();
                report.coverage = None;
                report.status = "Could not run tests";
                report.output.push_str(&format!("\n{e}\n"));
            }
            Ok(()) => {}
        }
        if report.incomplete {
            report.output.push_str(TRUNCATED);
            if report.status == "Finished" {
                report.status = "Output truncated";
            }
        }
        if let Action::Selected(selected) = &action {
            if report.status == "Finished"
                && selected.iter().any(|id| !report.tests.contains_key(id))
            {
                report.status = "No result";
                report
                    .output
                    .push_str("\nSome selected tests did not report a result. Discover again.\n");
            }
        }
        report.elapsed = Some(started.elapsed());
        report
    }

    async fn run_inner(
        &self,
        action: &Action,
        cancel: &mut oneshot::Receiver<()>,
        report: &mut Report,
    ) -> io::Result<()> {
        if self.provider == Provider::Extension {
            return Err(io::Error::other("Extension tests require their approved extension host."));
        }
        let canonical = self.root.canonicalize()?;
        if let Action::Coverage(selection) = action {
            measured::run(self, selection, None, cancel, report).await?;
        } else if let Action::File(plan) = action {
            if self.provider == Provider::Rust || plan.cargo.is_some() {
                self.cargo_file(plan, cancel, report).await?;
            } else {
                measured::run(self, &plan.selection, Some(plan), cancel, report).await?;
            }
        } else if self.provider == Provider::Node {
            node::run(self, &canonical, action, cancel, report).await?;
        } else {
            self.run_batches(action, cancel, report).await?;
        }
        let mut tests = std::mem::take(&mut report.tests);
        let pin = !self.in_container
            && self.route.is_none()
            && matches!(action, Action::Discover)
            && !report.incomplete
            && report.status == "Finished";
        let pin_python = pin && self.provider.uses_python();
        let pin_rust = pin && self.provider == Provider::Rust;
        let indexed = tokio::task::spawn_blocking(move || {
            cargo::locate(&canonical, &mut tests, pin_rust);
            let mut cache = std::collections::HashMap::new();
            for case in tests.values_mut() {
                case.validate_sources(&canonical, &mut cache);
            }
            if pin_python {
                super::current::pin(&canonical, &mut tests);
            }
            tests
        });
        report.tests = tokio::select! {
            biased;
            _ = cancel => return Err(cancelled()),
            results = indexed => results?,
        };
        Ok(())
    }

    async fn cargo_targets(
        &self,
        cancel: &mut oneshot::Receiver<()>,
        report: &mut Report,
    ) -> io::Result<Vec<cargo::CargoTarget>> {
        let mut cmd = self.command("cargo")?;
        cmd.args(["metadata", "--format-version", "1", "--no-deps", "--color", "never"]);
        let meta = execute(cmd, &self.root, cancel, METADATA_CAP).await?;
        report.append(&meta.stderr);
        if !meta.success || meta.truncated {
            return Err(io::Error::other("Cargo metadata failed or exceeded its output limit."));
        }
        cargo::targets(&meta.stdout, &self.root, self.in_container)
    }

    async fn cargo_file(
        &self,
        plan: &Arc<current::Plan>,
        cancel: &mut oneshot::Receiver<()>,
        report: &mut Report,
    ) -> io::Result<()> {
        let Some(catalog) = &plan.cargo else { return Err(io::Error::other(current::CHANGED)) };
        let selection = &plan.selection;
        if self.provider != Provider::Rust
            || self.in_container
            || self.route.is_some()
            || selection.provider != self.provider
            || selection.root != self.root
            || self.root.canonicalize()? != self.root
        {
            return Err(io::Error::other("Local Cargo test provider changed. Discover again."));
        }
        // Keep verification and execution to one exact libtest invocation.
        if selection.ids.iter().map(|id| id.name.len() + 3).sum::<usize>() > ARGV_BUDGET {
            return Err(io::Error::other("Too many Cargo test names. Select a smaller group."));
        }
        let verify = || {
            let plan = plan.clone();
            tokio::task::spawn_blocking(move || plan.verify())
        };
        verify().await??;
        // Metadata resolves implicit targets too. Never refresh the list of
        // tests or silently switch targets inside a file or cursor command.
        let targets = self.cargo_targets(cancel, report).await?;
        if targets.iter().filter(|t| *t == catalog.target.as_ref()).count() != 1 {
            return Err(io::Error::other("Cargo test target changed. Discover again."));
        }
        verify().await??;
        self.run_batches(&Action::Selected(selection.ids.clone()), cancel, report).await?;
        if report.incomplete || report.tests.keys().ne(selection.ids.iter()) {
            return Err(io::Error::other(
                "Missing, extra or incomplete Cargo test results. Discover again.",
            ));
        }
        verify().await?
    }

    async fn run_batches(
        &self,
        action: &Action,
        cancel: &mut oneshot::Receiver<()>,
        report: &mut Report,
    ) -> io::Result<()> {
        let mut batches: BTreeMap<CargoBatch, Vec<&str>> = BTreeMap::new();
        let discover = matches!(action, Action::Discover);
        if let Action::Selected(selected) = action {
            if selected.is_empty() {
                return Err(io::Error::other("Select a test first."));
            }
            for test in selected {
                let target = match (&test.target, self.provider) {
                    (Target::Cargo(target), Provider::Rust) => Some(target.clone()),
                    (Target::Python, Provider::Python | Provider::Pytest) => None,
                    _ => return Err(io::Error::other("Test provider changed. Discover again.")),
                };
                batches.entry(target).or_default().push(&test.name);
            }
        } else if self.provider == Provider::Rust {
            for target in self.cargo_targets(cancel, report).await? {
                batches.insert(Some(target.into()), Vec::new());
            }
        } else {
            batches.insert(None, Vec::new());
        }

        let mut remaining_bytes = RESULT_BUDGET;
        for (target, names) in batches {
            if let Some(cargo) = &target {
                report.append(&format!("\n── {} ──\n", cargo.label()));
            }
            let mut remaining = names.as_slice();
            loop {
                // Leave room for quoting, interpreter, driver, folder and target on Windows.
                let mut size = 0;
                let count = remaining
                    .iter()
                    .take_while(|name| {
                        size += name.len() + 3;
                        size <= ARGV_BUDGET
                    })
                    .count();
                if count == 0 && !remaining.is_empty() {
                    return Err(io::Error::other("Test name exceeds the command-line limit."));
                }
                let (chunk, rest) = remaining.split_at(count);
                remaining = rest;
                let mut filters = Vec::new();
                if target.as_ref().is_some_and(|t| t.is_doc()) && !chunk.is_empty() {
                    // rustdoc splits test arguments at spaces. Verify unambiguous filters against
                    // a fresh listing before running anything instead of broadening the selection.
                    let list = self.test_command(&target, true, &[])?;
                    let listing = execute(list, &self.root, cancel, CAP).await?;
                    if !listing.success || listing.truncated {
                        report.append(&listing.stderr);
                        return Err(io::Error::other("Cannot verify doctest selection."));
                    }
                    filters = cargo::doc_filters(&listing.stdout, chunk)?;
                }
                let cmd = self.test_command(
                    &target,
                    discover,
                    if filters.is_empty() { chunk } else { &filters },
                )?;
                let result = execute(cmd, &self.root, cancel, CAP).await?;
                if !result.success {
                    if target.as_ref().is_some_and(|t| t.optional)
                        && result.stderr.lines().any(|s| {
                            s.starts_with("error: target ") && s.contains(" requires the features:")
                        })
                    {
                        report.append("Skipped target requiring disabled features.\n");
                        break;
                    }
                    report.status = "Failed";
                }
                report.incomplete |= result.truncated;
                let stdout = if result.stdout.len() <= remaining_bytes {
                    remaining_bytes -= result.stdout.len();
                    &result.stdout[..]
                } else {
                    let end = vsr_syntax::floor_char_boundary(&result.stdout, remaining_bytes);
                    remaining_bytes = 0;
                    report.incomplete = true;
                    result.stdout[..end].rsplit_once('\n').map_or("", |(s, _)| s)
                };
                if let Some(cargo) = &target {
                    report.append(&result.stdout);
                    if !cargo::parse(cargo, stdout, discover, &mut report.tests) {
                        return Err(io::Error::other("Duplicate Cargo test IDs. Discover again."));
                    }
                } else {
                    report.python_output(stdout, discover);
                }
                if report.tests.len() > MAX_CASES {
                    report.incomplete = true;
                    remaining_bytes = 0;
                    while report.tests.len() > MAX_CASES {
                        report.tests.pop_last();
                    }
                }
                report.append(&result.stderr);
                if remaining.is_empty() {
                    break;
                }
            }
        }

        Ok(())
    }
}

struct ProcessOutput {
    success: bool,
    stdout: String,
    stderr: String,
    truncated: bool,
}

async fn drain(mut stream: impl AsyncRead + Unpin, limit: usize) -> io::Result<(String, bool)> {
    let mut buf = [0; 8192];
    let mut bytes = Vec::new();
    let mut truncated = false;
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let keep = n.min(limit - bytes.len());
        bytes.extend_from_slice(&buf[..keep]);
        truncated |= keep < n;
    }
    if truncated {
        // An incomplete protocol line is never a valid result.
        bytes.truncate(bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1));
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

#[cfg(windows)]
fn taskkill_path(root: &Path) -> Option<PathBuf> {
    root.is_absolute().then(|| root.join(r"System32\taskkill.exe"))
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Cancelled")
}

async fn execute(
    cmd: Command,
    root: &Path,
    cancel: &mut oneshot::Receiver<()>,
    stdout_limit: usize,
) -> io::Result<ProcessOutput> {
    execute_with_input(cmd, root, cancel, stdout_limit, None).await
}

async fn execute_with_input(
    cmd: Command,
    root: &Path,
    cancel: &mut oneshot::Receiver<()>,
    stdout_limit: usize,
    input: Option<&[u8]>,
) -> io::Result<ProcessOutput> {
    execute_process(cmd, root, cancel, Capture::Pipe(stdout_limit), input).await
}

enum Capture<'a> {
    Pipe(usize),
    Report(&'a std::fs::File, std::time::Duration),
}

async fn execute_process(
    mut cmd: Command,
    root: &Path,
    cancel: &mut oneshot::Receiver<()>,
    capture: Capture<'_>,
    input: Option<&[u8]>,
) -> io::Result<ProcessOutput> {
    if !matches!(cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
        return Err(cancelled());
    }
    let output = match capture {
        Capture::Pipe(_) => Stdio::piped(),
        Capture::Report(file, _) => Stdio::from(file.try_clone()?),
    };
    cmd.current_dir(root).stdout(output).stderr(Stdio::piped()).kill_on_drop(true);
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take().ok_or_else(|| io::Error::other("Missing test stderr"))?;
    let stdin = child.stdin.take();
    let wait = async {
        let send = async move {
            if let (Some(mut stream), Some(input)) = (stdin, input) {
                if let Err(e) = stream.write_all(input).await {
                    // The CLI may reject the command before reading its input.
                    if e.kind() != io::ErrorKind::BrokenPipe {
                        return Err(e);
                    }
                }
            }
            Ok(())
        };
        let read_output = async {
            match (stdout, &capture) {
                (Some(pipe), Capture::Pipe(limit)) => drain(pipe, *limit).await,
                (None, Capture::Report(..)) => Ok((String::new(), false)),
                _ => Err(io::Error::other("Missing test stdout")),
            }
        };
        // On Unix keep the group leader unreaped while a descendant still
        // holds a pipe. Cancel can then address the original process group
        // even when the test launcher has already exited.
        #[cfg(unix)]
        let (exit, (stdout, out_cut), (stderr, err_cut), ()) = {
            let (out, err, ()) = tokio::try_join!(read_output, drain(stderr, CAP), send)?;
            (child.wait().await?, out, err, ())
        };
        #[cfg(not(unix))]
        let (exit, (stdout, out_cut), (stderr, err_cut), ()) =
            tokio::try_join!(child.wait(), read_output, drain(stderr, CAP), send)?;
        Ok(ProcessOutput { success: exit.success(), stdout, stderr, truncated: out_cut || err_cut })
    };
    let stop = async {
        match capture {
            Capture::Pipe(_) => {
                let _ = cancel.await;
            }
            Capture::Report(_, timeout) => {
                if tokio::time::timeout(timeout, cancel).await.is_err() {
                    return io::Error::new(io::ErrorKind::TimedOut, "Test run timed out.");
                }
            }
        }
        cancelled()
    };
    tokio::select! {
        biased;
        reason = stop => {
            if let Some(pid) = child.id() {
                #[cfg(unix)]
                let _ = Command::new("/bin/kill")
                    .args(["-KILL", "--", &format!("-{pid}")]).status().await;
                #[cfg(windows)]
                if let Some(taskkill) = std::env::var_os("SystemRoot")
                    .and_then(|root| taskkill_path(Path::new(&root)))
                {
                    let _ = Command::new(taskkill).creation_flags(0x0800_0000)
                        .args(["/T", "/F", "/PID", &pid.to_string()]).output().await;
                }
            }
            let _ = child.kill().await;
            Err(reason)
        }
        result = wait => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_marks_repeated_python_results_without_changing_live_reporting() {
        let mut report = Report::default();
        report.python_output(
            "VSR:{\"name\":\"a\",\"status\":\"failed\"}\nVSR:{\"name\":\"b\",\"status\":\"passed\"}\n",
            false,
        );
        report.python_output("VSR:{\"name\":\"a\",\"status\":\"passed\"}\n", false);
        assert_eq!(report.tests.len(), 2);
        let mut cases = report.tests.values();
        let first = cases.next().unwrap();
        assert!(first.python_duplicate && first.status == Status::Passed);
        assert!(!cases.next().unwrap().python_duplicate && !report.incomplete);
    }

    #[cfg(windows)]
    #[test]
    fn cancellation_only_uses_absolute_system_taskkill() {
        assert!(taskkill_path(Path::new("")).is_none());
        assert!(taskkill_path(Path::new("Windows")).is_none());
        assert!(taskkill_path(Path::new(r"\Windows")).is_none());
        assert_eq!(
            taskkill_path(Path::new(r"D:\Windows")),
            Some(PathBuf::from(r"D:\Windows\System32\taskkill.exe"))
        );
    }

    #[tokio::test]
    async fn capped_output_does_not_invent_complete_records() {
        let (output, truncated) = drain(&b"first\nsecond\nlast"[..], 9).await.unwrap();
        assert!(truncated);
        assert_eq!(output, "first\n");
        let mut report = Report::default();
        report.append(&"x".repeat(2 * CAP - 1));
        report.append("📝");
        assert!(report.incomplete);
        assert_eq!(report.output.len(), 2 * CAP - 1);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn cancel_reaches_a_pipe_holder_after_the_test_launcher_exits() {
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "(sleep 1.5; echo orphan > orphan) >&2 & echo $$ > leader; exit 0"]);
        let (tx, mut rx) = oneshot::channel();
        let stop = async {
            let exited = || {
                std::fs::read_to_string(dir.path().join("leader"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .is_some_and(|pid| {
                        let path = format!("/proc/{pid}/stat");
                        std::fs::read_to_string(path).map_or(true, |s| s.contains(") Z "))
                    })
            };
            while !exited() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            tx.send(()).unwrap();
        };
        let wait = execute(cmd, dir.path(), &mut rx, 1024);
        let result =
            tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(wait, stop) })
                .await
                .unwrap()
                .0;
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::Interrupted));
        tokio::time::sleep(Duration::from_millis(1650)).await;
        assert!(!dir.path().join("orphan").exists());
    }

    #[test]
    fn container_commands_preserve_arguments_and_use_python3() {
        let dir = tempfile::tempdir().unwrap();
        let route = crate::containers::fixture_runner_route(&dir, "a folder");
        let runner = Runner {
            root: route.root.clone(),
            in_container: true,
            route: Some(route),
            provider: Provider::Pytest,
            python: "local-only-python".into(),
        };
        let cmd = runner.test_command(&None, false, &["file.py::test[spaces ; []]"]).unwrap();
        let argv = cmd.as_std().get_args().collect::<Vec<_>>();
        // A Windows npm installation can use node.exe followed by the CLI script.
        let exec = argv.iter().position(|v| *v == "exec").expect("container exec");
        assert!(exec <= 1);
        assert_eq!(&argv[exec..exec + 2], ["exec", "--workspace-folder"]);
        assert_eq!(
            Path::new(argv[exec + 2]).canonicalize().unwrap(),
            runner.root.canonicalize().unwrap()
        );
        assert_eq!(argv[exec + 7], "python3");
        assert_eq!(argv.last().unwrap().to_string_lossy(), "file.py::test[spaces ; []]");
    }
}
