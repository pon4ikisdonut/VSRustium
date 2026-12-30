//! Run the selected driver once. A private, already-open file carries
//! results and LCOV together, separately from arbitrary test output.
use super::{
    cancelled, execute_process, node, Capture, Report, Runner, MAX_CASES, PYTHON, RESULT_BUDGET,
};
use crate::tasks::variables::command_path;
use crate::testing::{coverage, current, debug, Provider, Target, TestId};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tokio::process::Command;
use tokio::sync::oneshot;

const TIMEOUT: Duration = Duration::from_secs(120);

fn private_report(root: &Path) -> io::Result<(tempfile::TempDir, File)> {
    let temp = std::env::temp_dir().canonicalize()?;
    if temp.starts_with(root) {
        return Err(io::Error::other("Choose a system temp directory outside the test folder."));
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix("vsrustium-coverage-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let directory = builder.tempdir_in(temp)?;
    if directory.path().canonicalize()? != directory.path() {
        return Err(io::Error::other("Coverage directory changed."));
    }
    let file = tempfile::tempfile_in(directory.path())?;
    Ok((directory, file))
}

fn sources(selection: &coverage::Selection) -> io::Result<BTreeMap<PathBuf, (u64, SystemTime)>> {
    let root = &selection.root;
    if root.canonicalize()? != *root {
        return Err(io::Error::other("Active folder changed. Reopen the folder."));
    }
    let mut files = BTreeMap::new();
    for (relative, _) in selection.locations.values() {
        if files.contains_key(relative) {
            continue;
        }
        let source = coverage::local_file(root, relative).map_err(io::Error::other)?;
        if source != root.join(relative) {
            return Err(io::Error::other("Python test source changed. Discover again."));
        }
        let meta = source.metadata()?;
        files.insert(relative.clone(), (meta.len(), meta.modified()?));
    }
    Ok(files)
}

fn collect(
    mut file: File,
    selection: &coverage::Selection,
    stopped: impl Fn() -> bool,
) -> io::Result<Report> {
    const START: &str = "\nVSR-LCOV\n";
    const END: &str = "\nVSR-END\n";
    file.rewind()?;
    let limit = (RESULT_BUDGET + START.len() + END.len()) as u64 + coverage::MAX_BYTES;
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    let (events, lcov) = text
        .split_once(START)
        .ok_or_else(|| io::Error::other("Incomplete coverage run. See test output."))?;
    let mut data = events_report(selection, events)?;
    let label = match selection.ids.as_slice() {
        [TestId { target: Target::Node { file, suite }, name }] => {
            let path = suite
                .iter()
                .map(String::as_str)
                .chain([name.as_ref()])
                .collect::<Vec<_>>()
                .join(" › ");
            format!("node:test · {file} · {path}")
        }
        [id] => format!("{} · {}", selection.provider.label(), id.name),
        ids => format!("{} · {} selected tests", selection.provider.label(), ids.len()),
    };
    data.coverage = Some(match lcov.strip_suffix(END) {
        Some(error) if selection.node.is_some() && error.starts_with("VSR-ERROR:") => {
            Err(serde_json::from_str::<String>(&error["VSR-ERROR:".len()..])
                .unwrap_or_else(|_| "Node.js coverage unavailable.".into()))
        }
        Some(lcov) if text.len() as u64 <= limit => {
            coverage::parse(&selection.root, label.into(), lcov, stopped)
                .map_err(|error| format!("Cannot display generated LCOV. {error:#}"))
        }
        _ => Err("Incomplete LCOV report. See test output.".into()),
    });
    Ok(data)
}

fn events_report(selection: &coverage::Selection, events: &str) -> io::Result<Report> {
    if events.len() > RESULT_BUDGET
        || events.lines().filter(|s| !s.is_empty()).count() != selection.ids.len()
    {
        return Err(io::Error::other("Missing, extra or duplicate test results. Discover again."));
    }
    let mut data = Report::default();
    if let Some(node) = &selection.node {
        node::measured::verify(&selection.root, node, events, &mut data)?;
    } else {
        data.python_output(events, false);
        if data.tests.len() != selection.ids.len()
            || selection.ids.iter().any(|id| {
                let source = data.tests.get(id).and_then(|case| case.source.as_ref());
                source.is_none_or(|s| {
                    selection
                        .locations
                        .get(id.name.as_ref())
                        .is_none_or(|(path, line)| path != &s.path || *line != s.line)
                })
            })
        {
            return Err(io::Error::other("Python test identity changed. Discover again."));
        }
    }
    Ok(data)
}

fn python(
    runner: &Runner,
    selection: &coverage::Selection,
    cwd: &Path,
    plan: Option<&current::Plan>,
    temporary: &Path,
) -> io::Result<(Command, Vec<u8>)> {
    if !runner.provider.uses_python()
        || selection.node.is_some()
        || runner.python != selection.python
    {
        return Err(io::Error::other("Choose the selected local Python environment."));
    }
    if selection.ids.is_empty()
        || selection.ids.len() > MAX_CASES
        || selection.ids.len() != selection.locations.len()
        || selection.ids.iter().any(|id| {
            id.target != Target::Python || !selection.locations.contains_key(id.name.as_ref())
        })
    {
        return Err(io::Error::other("Select discovered Python tests first."));
    }
    let cursor = plan.and_then(|plan| plan.cursor.as_ref());
    let locations = cursor.map_or(&selection.locations, |run| &run.catalog.locations);
    if let Some(run) = cursor {
        // The driver receives the full catalog and a line. That line must
        // select exactly the same IDs and locations as the reviewed plan.
        if run.line == 0
            || locations.len() > MAX_CASES
            || !locations
                .iter()
                .filter(|(_, (_, line))| *line == run.line)
                .eq(selection.locations.iter())
        {
            return Err(io::Error::other(current::CHANGED));
        }
    }
    let input = serde_json::to_vec(locations)?;
    if input.len() > RESULT_BUDGET {
        return Err(io::Error::other("Test selection exceeds 4 MiB. Select a smaller group."));
    }
    let program = debug::executable(runner.python.trim(), cwd).map_err(io::Error::other)?;
    if let Some(interpreter) = plan.and_then(|plan| plan.interpreter.as_ref()) {
        interpreter.verify(&program)?;
    }
    let provider = if runner.provider == Provider::Pytest { "pytest" } else { "unittest" };
    let mut cmd = runner.command(&program)?;
    cmd.args(["-I", "-B", "-u", "-X", "utf8"]);
    if let Some(plan) = plan {
        let rel = plan.path.strip_prefix(&runner.root).map_err(io::Error::other)?;
        if locations.values().any(|(path, _)| path != rel) {
            return Err(io::Error::other(current::CHANGED));
        }
        let temp = command_path(temporary).map_err(io::Error::other)?;
        let digest = format!("{:x}", sha2::digest::Output::<sha2::Sha256>::from(plan.revision));
        cmd.arg("-X")
            .arg(format!("pycache_prefix={temp}"))
            .args(["-c", PYTHON, provider, if cursor.is_some() { "cursor" } else { "file" }])
            .arg(rel)
            .arg(digest);
        if let Some(run) = cursor {
            cmd.arg(run.line.to_string());
        }
    } else {
        cmd.args(["-c", PYTHON, provider, "coverage"]);
    }
    for key in [
        "COVERAGE_FILE",
        "COVERAGE_PROCESS_START",
        "COVERAGE_RCFILE",
        "COVERAGE_DEBUG",
        "COVERAGE_DEBUG_FILE",
        "PYTEST_ADDOPTS",
        "PYTEST_PLUGINS",
    ] {
        cmd.env_remove(key);
    }
    Ok((cmd, input))
}

pub(super) async fn run(
    runner: &Runner,
    selection: &std::sync::Arc<coverage::Selection>,
    plan: Option<&std::sync::Arc<current::Plan>>,
    cancel: &mut oneshot::Receiver<()>,
    report: &mut Report,
) -> io::Result<()> {
    if runner.in_container
        || runner.route.is_some()
        || runner.root != selection.root
        || runner.provider != selection.provider
    {
        return Err(io::Error::other("Test selection requires the same local environment."));
    }
    let cwd = PathBuf::from(command_path(&runner.root).map_err(io::Error::other)?.as_ref());
    let (directory, file) = private_report(&runner.root)?;
    let before = sources(selection)?;
    if let Some(plan) = plan {
        plan.verify()?;
    }
    let (cmd, input) = if runner.provider == Provider::Node {
        node::measured::prepare(
            runner,
            selection,
            &cwd,
            directory.path(),
            plan.map(AsRef::as_ref),
            cancel,
            report,
        )
        .await?
    } else {
        python(runner, selection, &cwd, plan.map(AsRef::as_ref), directory.path())?
    };
    if cwd.canonicalize()? != runner.root {
        return Err(io::Error::other("Active folder changed. Reopen the folder."));
    }
    let result =
        execute_process(cmd, &cwd, cancel, Capture::Report(&file, TIMEOUT), Some(&input)).await?;
    report.incomplete = result.truncated;
    if file.metadata()?.len() == 0 {
        let error = result.stderr.trim();
        return Err(io::Error::other(if error.is_empty() {
            format!("{} returned no test results. Discover again.", runner.provider.label())
        } else {
            error.to_owned()
        }));
    }
    report.append(&result.stderr);
    let (tx, rx) = oneshot::channel();
    let selection = selection.clone();
    let plan = plan.cloned();
    tokio::task::spawn_blocking(move || {
        let _directory = directory;
        let read = || -> io::Result<Report> {
            let Some(plan) = plan else { return collect(file, &selection, || tx.is_closed()) };
            plan.verify()?;
            let mut events = String::new();
            let mut file = file;
            file.rewind()?;
            file.take(RESULT_BUDGET as u64 + 1).read_to_string(&mut events)?;
            events_report(&selection, &events)
        };
        let parsed = read().and_then(|data| {
            if before != sources(&selection)? {
                return Err(io::Error::other("Python test files changed. Discover again."));
            }
            Ok(data)
        });
        let _ = tx.send(parsed);
    });
    let data = tokio::select! {
        biased;
        _ = cancel => return Err(cancelled()),
        reply = rx => reply.map_err(|_| io::Error::other("Test result reader stopped."))??,
    };
    report.incomplete |= data.incomplete;
    report.append(&data.output);
    report.tests = data.tests;
    report.coverage = data.coverage;
    if !result.success {
        report.status = "Failed";
    }
    Ok(())
}

#[cfg(test)]
mod tests;
