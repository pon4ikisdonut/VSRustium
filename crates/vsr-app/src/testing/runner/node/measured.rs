//! One local node:test invocation per selection, including a filtered suite.
//! The app supplies the driver on stdin and receives only its protocol on stdout.
use super::{parse, patterns, scan, validate_patterns, Report, Runner, ARGV_BUDGET, MAX_CASES};
use crate::tasks::variables::command_path;
use crate::testing::{coverage, current, debug, Status, Target};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use tokio::process::Command;
use tokio::sync::oneshot;

const DRIVER: &str = concat!(include_str!("driver.cjs"), "\n", include_str!("coverage.cjs"));
const CHANGED: &str = "Node test source or identity changed. Discover again.";

fn entry(root: &Path, node: &coverage::NodeSource) -> io::Result<PathBuf> {
    let relative = Path::new(node.file.as_ref());
    let path = coverage::local_file(root, relative).map_err(io::Error::other)?;
    if path.strip_prefix(root).ok() != Some(relative) {
        return Err(io::Error::other(CHANGED));
    }
    Ok(path)
}

pub(in crate::testing::runner) async fn prepare(
    runner: &Runner,
    selection: &coverage::Selection,
    cwd: &Path,
    temporary: &Path,
    file_plan: Option<&current::Plan>,
    cancel: &mut oneshot::Receiver<()>,
    report: &mut Report,
) -> io::Result<(Command, Vec<u8>)> {
    let node = selection.node.as_ref().ok_or_else(|| io::Error::other(CHANGED))?;
    let file_run = file_plan.is_some();
    let ids = &selection.ids;
    if ids.is_empty()
        || ids.len() > MAX_CASES
        || ids.len() != node.lines.len()
        || !selection.locations.is_empty()
        || ids.iter().any(|id| {
            !node.lines.contains_key(id)
                || !matches!(&id.target, Target::Node { file, .. } if *file == node.file)
        })
    {
        return Err(io::Error::other(CHANGED));
    }
    let plan = patterns(ids)?;
    let names = plan.get(&node.file).ok_or_else(|| io::Error::other(CHANGED))?;
    let size = node.file.len()
        + cwd.as_os_str().len()
        + 128
        + names.values().map(|name| name.len() * 2 + 3).sum::<usize>();
    if names.len() != ids.len() || size > ARGV_BUDGET {
        return Err(io::Error::other(
            "Node needs a single unambiguous run. Select a smaller group with unique names.",
        ));
    }
    let index = scan(&runner.root, BTreeSet::from([node.file.clone()]), cancel).await?;
    if index.files.get(&node.file) != Some(&node.revision) {
        return Err(io::Error::other(CHANGED));
    }
    if let Some(run) = file_plan.and_then(|plan| plan.cursor.as_ref()) {
        // Reconfirm the full static catalog and the single selected call
        // before passing a nonempty exact name pattern to the file driver.
        let catalog = run.catalog.node.as_ref().ok_or_else(|| io::Error::other(CHANGED))?;
        if ids.len() != 1
            || node.lines.get(&ids[0]) != Some(&run.line)
            || catalog.file != node.file
            || catalog.revision != node.revision
            || catalog.lines.len() != index.tests.len()
            || !index.duplicates.is_empty()
            || index.tests.iter().any(|(id, case)| {
                case.node_call
                    .is_none_or(|call| catalog.lines.get(id) != Some(&(call.line as usize)))
            })
        {
            return Err(io::Error::other(CHANGED));
        }
    }
    validate_patterns(ids, &plan, &index.tests)?;
    for id in ids {
        if index.duplicates.contains(id) {
            return Err(io::Error::other("Cannot isolate duplicate names within a Node suite."));
        }
        if let Some(case) = index.tests.get(id) {
            if case.source.as_ref().map(|s| s.line) != Some(node.lines[id]) {
                return Err(io::Error::other(CHANGED));
            }
        }
    }
    let path = entry(&runner.root, node)?;
    let executable = debug::executable("node", cwd).map_err(io::Error::other)?;
    if let Some(run) = file_plan.filter(|run| run.node_catalog.is_some()) {
        let catalog = run
            .node_catalog
            .as_ref()
            .and_then(|c| c.node.as_ref())
            .ok_or_else(|| io::Error::other(CHANGED))?;
        if run.cursor.is_some()
            || run.revision != *node.revision
            || run.path != path
            || node.file != catalog.file
            || node.lines.iter().any(|(id, line)| catalog.lines.get(id) != Some(line))
            || catalog.lines.len() != index.tests.len()
            || !index.duplicates.is_empty()
        {
            return Err(io::Error::other(CHANGED));
        }
        for (id, case) in index.tests {
            let call = case
                .node_call
                .filter(|call| {
                    call.count as usize == catalog.lines.len()
                        && catalog.lines.get(&id) == Some(&(call.line as usize))
                })
                .ok_or_else(|| io::Error::other(CHANGED))?;
            report.node_calls.insert(id, call);
        }
        let interpreter = run.interpreter.clone().ok_or_else(|| io::Error::other(CHANGED))?;
        let program = executable.clone();
        let root = runner.root.clone();
        let (tx, check) = oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let result = interpreter.verify_node(&root, &program, || tx.is_closed());
            let _ = tx.send(result);
        });
        tokio::select! {
            biased;
            _ = cancel => return Err(super::cancelled()),
            result = check => result.map_err(|_| io::Error::other("Node.js verification stopped."))??,
        }
        run.verify()?;
    }
    let mut command = runner.command(&executable)?;
    let digest = format!("{:x}", sha2::digest::Output::<Sha256>::from(*node.revision));
    command.arg("-").arg(node.file.as_ref());
    if file_run {
        command.arg("--vsr-file");
    }
    command.arg(cwd).arg(digest).args(names.values());
    // Avoid inherited preloads, custom loaders, persisted V8 reports and
    // compile caches. Node's profiler scratch files die with the private run.
    for key in ["NODE_OPTIONS", "NODE_V8_COVERAGE", "NODE_COMPILE_CACHE", "NODE_TEST_CONTEXT"] {
        command.env_remove(key);
    }
    command.env("NODE_DISABLE_COMPILE_CACHE", "1");
    let temp = command_path(temporary).map_err(io::Error::other)?;
    for key in ["TMP", "TEMP", "TMPDIR"] {
        command.env(key, temp.as_ref());
    }
    let driver = if file_run { super::DRIVER } else { DRIVER.as_bytes() };
    Ok((command, driver.to_vec()))
}

pub(in crate::testing::runner) fn verify(
    root: &Path,
    node: &coverage::NodeSource,
    events: &str,
    report: &mut Report,
) -> io::Result<()> {
    let path = entry(root, node)?;
    let mut bytes = Vec::new();
    std::fs::File::open(&path)?.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    let actual: [u8; 32] = Sha256::digest(bytes).into();
    if actual != *node.revision || entry(root, node)? != path {
        return Err(io::Error::other(CHANGED));
    }
    parse(&node.file, &node.revision, events, Some(&node.lines.keys().collect()), report)?;
    if report.tests.len() != node.lines.len()
        || node.lines.iter().any(|(id, line)| {
            let source = report
                .tests
                .get(id)
                .filter(|case| {
                    matches!(case.status, Status::Passed | Status::Skipped | Status::Failed)
                })
                .and_then(|case| case.source.as_ref());
            source.is_none_or(|s| s.path != Path::new(node.file.as_ref()) || s.line != *line)
        })
    {
        return Err(io::Error::other(CHANGED));
    }
    Ok(())
}
