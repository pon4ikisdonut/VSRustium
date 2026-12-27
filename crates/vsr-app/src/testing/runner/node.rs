//! Node's built-in runner. Targets are exact relative file names, never globs.
pub(in crate::testing) mod discovery;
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

type Selection = BTreeMap<Arc<str>, BTreeSet<String>>;

fn selection(action: &Action) -> io::Result<Selection> {
    let mut plan = Selection::new();
    if let Action::Selected(ids) = action {
        if ids.is_empty() {
            return Err(io::Error::other("Select a test first."));
        }
        for id in ids {
            let Target::Node { file, suite } = &id.target else {
                return Err(io::Error::other("Test provider changed. Discover again."));
            };
            let name = suite
                .iter()
                .map(String::as_str)
                .chain([id.name.as_ref()])
                .collect::<Vec<_>>()
                .join(" ");
            if name.is_empty() || name.contains('\0') {
                return Err(io::Error::other("Node cannot select this test name."));
            }
            plan.entry(file.clone()).or_default().insert(name);
        }
    }
    Ok(plan)
}

// Node compares patterns against both a bare name and its full, space-joined
// hierarchy. Matching a suite selects its descendants. Reject a known ambiguous
// choice before executing any files.
fn validate(action: &Action, plan: &Selection, index: &discovery::Inventory) -> io::Result<()> {
    let Action::Selected(ids) = action else { return Ok(()) };
    if plan.keys().any(|file| !index.files.contains(file)) {
        return Err(io::Error::other("A selected Node test file changed. Discover again."));
    }
    let selected = ids.iter().collect::<BTreeSet<_>>();
    for id in index.tests.keys().filter(|id| !selected.contains(id)) {
        let Target::Node { file, suite } = &id.target else { continue };
        let Some(patterns) = plan.get(file) else { continue };
        let mut prefix = String::new();
        for part in suite.iter().map(String::as_str).chain([id.name.as_ref()]) {
            if !prefix.is_empty() {
                prefix.push(' ');
            }
            prefix.push_str(part);
            if patterns.contains(part) || patterns.contains(&prefix) {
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

fn parse(file: &Arc<str>, stdout: &str, report: &mut Report) {
    for line in stdout.lines() {
        if report.tests.len() >= MAX_CASES {
            report.incomplete = true;
            return;
        }
        let Ok(event) = serde_json::from_str::<Event>(line) else {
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
        if let Some(previous) = report.tests.get(&id).map(|case| case.status) {
            report
                .append("Node reported a duplicate name in one suite. Results grouped by name.\n");
            if previous == Status::Failed {
                continue;
            }
        }
        report.tests.insert(id, event.case);
    }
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
    let flag = Arc::new(AtomicBool::new(false));
    let stop = flag.clone();
    let root = root.to_owned();
    let task = tokio::task::spawn_blocking(move || discovery::scan(&root, &stop, &files));
    let index = tokio::select! {
        biased;
        _ = &mut *cancel => {
            flag.store(true, Ordering::Relaxed);
            return Err(cancelled());
        }
        index = task => index??,
    };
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
    for file in index.files {
        report.append(&format!("\n── {file} ──\n"));
        let names = plan.get(&file).into_iter().flatten().collect::<Vec<_>>();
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
            let mut cmd = runner.command("node");
            cmd.arg("-").arg(file.as_ref()).args(batch);
            let result =
                execute_with_input(cmd, &runner.root, cancel, CAP.min(budget), Some(DRIVER))
                    .await?;
            if !result.success {
                report.status = "Failed";
            }
            report.incomplete |= result.truncated;
            budget = budget.saturating_sub(result.stdout.len());
            parse(&file, &result.stdout, report);
            report.append(&result.stderr);
            if rest.is_empty() {
                break;
            }
            remaining = rest;
        }
    }
    for (id, case) in &mut report.tests {
        if let Some(discovered) = index.tests.get(id) {
            case.node_revision.clone_from(&discovered.node_revision);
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
