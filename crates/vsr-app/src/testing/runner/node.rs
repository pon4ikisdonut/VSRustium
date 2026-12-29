//! Node's built-in runner. Targets are exact relative file names, never globs.
pub(in crate::testing) mod discovery;
pub(super) mod measured;
#[cfg(test)]
mod tests;

use super::{
    cancelled, execute_with_input, Action, Case, Cases, Report, Runner, Target, TestId,
    ARGV_BUDGET, CAP, MAX_CASES, RESULT_BUDGET,
};
use crate::testing::Status;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::oneshot;

const DRIVER: &[u8] = include_bytes!("node/driver.cjs");

// Node compares flattened names, but the driver must know which boundaries
// are actual suite separators. Pass each path as a separate JSON argument.
type Selection = BTreeMap<Arc<str>, BTreeMap<String, String>>;

fn selection(action: &Action) -> io::Result<Selection> {
    let Action::Selected(ids) = action else { return Ok(Selection::new()) };
    patterns(ids)
}

fn patterns(ids: &[TestId]) -> io::Result<Selection> {
    if ids.is_empty() {
        return Err(io::Error::other("Select a test first."));
    }
    let mut plan = Selection::new();
    for id in ids {
        let Target::Node { file, suite } = &id.target else {
            return Err(io::Error::other("Test provider changed. Discover again."));
        };
        let parts = suite.iter().map(String::as_str).chain([id.name.as_ref()]).collect::<Vec<_>>();
        if parts.iter().any(|part| part.trim().is_empty() || part.chars().any(char::is_control)) {
            return Err(io::Error::other("Node cannot select this test name."));
        }
        let tests = plan.entry(file.clone()).or_default();
        if tests.insert(parts.join(" "), serde_json::to_string(&parts)?).is_some() {
            return Err(io::Error::other(
                "Node cannot distinguish these test names. Use unique names.",
            ));
        }
    }
    Ok(plan)
}

// Include cached runtime cases, which a fresh static scan cannot see.
pub(in crate::testing) fn validate_known(
    ids: &[TestId],
    tests: &Cases,
) -> Result<(), &'static str> {
    if ids.iter().any(|id| tests.get(id).is_some_and(|case| case.node_duplicate)) {
        return Err("Node reported duplicate tests in one suite. Use unique names or Run All.");
    }
    let plan =
        patterns(ids).map_err(|_| "Invalid or ambiguous Node test names. Use unique names.")?;
    validate_patterns(ids, &plan, tests)
        .map_err(|_| "Node cannot isolate this selection. Select the group or use unique names.")
}

// Node compares patterns against both a bare name and its full, space-joined
// hierarchy. Matching a suite selects its descendants. Reject a known ambiguous
// choice before executing any files.
fn validate(action: &Action, plan: &Selection, index: &discovery::Inventory) -> io::Result<()> {
    let Action::Selected(ids) = action else { return Ok(()) };
    if plan.keys().any(|file| !index.files.contains_key(file)) {
        return Err(io::Error::other("A selected Node test file changed. Discover again."));
    }
    if ids.iter().any(|id| index.duplicates.contains(id)) {
        return Err(io::Error::other("Node cannot isolate duplicate names within a suite."));
    }
    validate_patterns(ids, plan, &index.tests)
}

fn validate_patterns(ids: &[TestId], plan: &Selection, tests: &Cases) -> io::Result<()> {
    let selected = ids.iter().collect::<BTreeSet<_>>();
    for id in tests.keys().filter(|id| !selected.contains(id)) {
        let Target::Node { file, suite } = &id.target else { continue };
        let Some(patterns) = plan.get(file) else { continue };
        let mut prefix = String::new();
        for part in suite.iter().map(String::as_str).chain([id.name.as_ref()]) {
            if !prefix.is_empty() {
                prefix.push(' ');
            }
            prefix.push_str(part);
            if patterns.contains_key(part) || patterns.contains_key(&prefix) {
                return Err(io::Error::other(format!(
                    "Node cannot isolate this selection in {file}. Select the group or use unique names."
                )));
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Event {
    suite: Vec<String>,
    name: String,
    #[serde(flatten)]
    case: Case,
}

fn parse(
    file: &Arc<str>,
    revision: &Arc<[u8; 32]>,
    stdout: &str,
    selected: Option<&BTreeSet<&TestId>>,
    report: &mut Report,
) -> io::Result<()> {
    for line in stdout.lines() {
        if report.tests.len() >= MAX_CASES {
            report.incomplete = true;
            break;
        }
        let Ok(mut event) = serde_json::from_str::<Event>(line) else {
            report.append(line);
            report.append("\n");
            continue;
        };
        let id = TestId {
            target: Target::Node { file: file.clone(), suite: event.suite.into() },
            name: event.name.into(),
        };
        if let Some(failure) = &event.case.failure {
            report.append(&format!("{}: {}\n", id.name, failure.message));
        }
        if selected.is_some_and(|ids| !ids.contains(&id) || report.tests.contains_key(&id)) {
            return Err(io::Error::other(
                "Unexpected or duplicate Node test result. Discover again or use unique names.",
            ));
        }
        if let Some(previous) = report.tests.get(&id).map(|case| case.status) {
            report
                .append("Node reported a duplicate name in one suite. Results grouped by name.\n");
            if previous == Status::Failed {
                report.tests.get_mut(&id).unwrap().node_duplicate = true;
                continue;
            }
            event.case.node_duplicate = true;
        }
        event.case.node_revision = Some(revision.clone());
        report.tests.insert(id, event.case);
    }
    Ok(())
}

pub(super) async fn run(
    runner: &Runner,
    root: &Path,
    action: &Action,
    cancel: &mut oneshot::Receiver<()>,
    report: &mut Report,
) -> io::Result<()> {
    let plan = selection(action)?;
    let files = plan.keys().cloned().collect();
    let index = scan(root, files, cancel).await?;
    if index.skipped > 0 {
        report.append(&format!(
            "Skipped {} oversized or unsupported Node test files.\n",
            index.skipped
        ));
    }
    validate(action, &plan, &index)?;
    if index.files.is_empty() {
        report.status = "No tests found";
        report.append("No matching JavaScript or TypeScript test files importing node:test.\n");
        return Ok(());
    }
    if matches!(action, Action::Discover) {
        report.append(&format!(
            "{} local files importing node:test. Dynamic names appear after Run All.\n",
            index.files.len()
        ));
        report.tests = index.tests;
        return Ok(());
    }
    let mut budget = RESULT_BUDGET;
    let selected = match action {
        Action::Selected(ids) => Some(ids.iter().collect::<BTreeSet<_>>()),
        _ => None,
    };
    for (file, revision) in index.files {
        report.append(&format!("\n── {file} ──\n"));
        let names =
            plan.get(&file).map(|tests| tests.values().collect::<Vec<_>>()).unwrap_or_default();
        let mut remaining = names.as_slice();
        loop {
            let mut size = file.len();
            let count = remaining
                .iter()
                .take_while(|name| {
                    size += name.len() * 2 + 3;
                    size <= ARGV_BUDGET
                })
                .count();
            if count == 0 && !remaining.is_empty() {
                return Err(io::Error::other("Test name exceeds the command-line limit."));
            }
            let (batch, rest) = remaining.split_at(count);
            let mut cmd = runner.command("node")?;
            cmd.arg("-").arg(file.as_ref()).args(batch);
            let result =
                execute_with_input(cmd, &runner.root, cancel, CAP.min(budget), Some(DRIVER))
                    .await?;
            if !result.success {
                report.status = "Failed";
            }
            report.incomplete |= result.truncated;
            budget = budget.saturating_sub(result.stdout.len());
            report.append(&result.stderr);
            parse(&file, &revision, &result.stdout, selected.as_ref(), report)?;
            if rest.is_empty() {
                break;
            }
            remaining = rest;
        }
    }
    if matches!(action, Action::All)
        && report.status == "Finished"
        && report.tests.is_empty()
        && !report.incomplete
    {
        report.status = "No tests found";
    }
    Ok(())
}

async fn scan(
    root: &Path,
    files: BTreeSet<Arc<str>>,
    cancel: &mut oneshot::Receiver<()>,
) -> io::Result<discovery::Inventory> {
    let flag = Arc::new(AtomicBool::new(false));
    let stop = flag.clone();
    let root = root.to_owned();
    let task = tokio::task::spawn_blocking(move || discovery::scan(&root, &stop, &files));
    tokio::select! {
        biased;
        _ = cancel => {
            flag.store(true, Ordering::Relaxed);
            Err(cancelled())
        }
        index = task => index?,
    }
}
