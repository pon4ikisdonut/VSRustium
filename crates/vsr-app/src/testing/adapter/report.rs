//! The adapter may only report the exact discovered selection. Never infer a
//! test's identity from its title, file, index, or a separator-joined string.
use super::{sources::Sources, Controller, Index};
use crate::testing::{Case, Report, Source, Status, Target, TestId};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

pub(super) struct Review {
    pub root: PathBuf,
    pub scoped: bool,
    pub controller: Arc<Controller>,
    pub expected: BTreeMap<TestId, Option<Source>>,
    pub sources: BTreeMap<PathBuf, String>,
    pub generation: Option<u32>,
    pub profile: Option<u32>,
    pub coverage: bool,
}

#[derive(Deserialize)]
pub(crate) struct Response {
    generation: u32,
    profile: Option<u32>,
    items: Vec<Entry>,
    #[serde(default)]
    output: String,
    coverage: Option<Vec<FileCoverage>>,
    #[serde(rename = "coverageError")]
    coverage_error: Option<String>,
}

#[derive(Deserialize)]
struct Entry {
    ids: Vec<String>,
    labels: Vec<String>,
    profiles: Option<Vec<u32>>,
    #[serde(flatten)]
    case: Case,
}

#[derive(Deserialize)]
pub(super) struct FileCoverage {
    pub path: PathBuf,
    pub lines: Vec<(usize, bool)>,
}

impl Review {
    pub fn validate(mut self, response: Response, cancelled: impl Fn() -> bool) -> Result<Report> {
        let discover = self.generation.is_none();
        ensure!(
            response.generation > 0 && self.generation.is_none_or(|g| g == response.generation),
            "Tests changed. Discover again."
        );
        ensure!(
            self.profile == response.profile && discover == self.profile.is_none(),
            "Unexpected test profile"
        );
        ensure!(
            response.items.len() <= 2048 && response.output.len() <= 512 * 1024,
            "Adapter results exceed 2048 tests or 512 KiB of output"
        );
        let mut sources = Sources::new(&self.root)?;
        let mut checked = BTreeMap::new();
        let mut allowed = BTreeMap::new();
        let mut counts = BTreeMap::new();
        let mut report = Report { output: response.output, ..Report::default() };
        let controller: Arc<str> = self.controller.id.as_str().into();
        let mut budget = 3 * 1024 * 1024usize;
        for Entry { mut ids, mut labels, mut case, profiles } in response.items {
            ensure!(!cancelled(), "Cancelled");
            ensure!(
                (1..=16).contains(&ids.len()) && ids.len() == labels.len(),
                "Invalid test hierarchy"
            );
            for value in ids.iter().chain(&labels) {
                ensure!(
                    value.len() <= 512
                        && !value.trim().is_empty()
                        && !value.chars().any(char::is_control),
                    "Invalid test ID or label"
                );
                budget = budget.checked_sub(value.len()).context("Adapter results exceed 3 MiB")?;
            }
            let name = ids.pop().context("Missing test ID")?.into();
            let id = TestId {
                target: Target::Extension { controller: controller.clone(), parents: ids.into() },
                name,
            };
            labels.insert(0, self.controller.label.clone());
            case.adapter_labels = Some(labels.into());
            ensure!(
                !self.scoped || case.source.is_some(),
                "Folder tests need a local test source."
            );
            if let Some(source) = &mut case.source {
                let digest = sources.check(source)?;
                checked.insert(source.path.strip_prefix(&self.root)?.to_owned(), digest.to_owned());
            }
            ensure!(
                (case.status == Status::Failed) == case.failure.is_some(),
                "Invalid test failure"
            );
            if let Some(failure) = &mut case.failure {
                ensure!(
                    !failure.message.is_empty() && failure.message.len() <= 16 * 1024,
                    "Invalid test message"
                );
                budget = budget
                    .checked_sub(failure.message.len())
                    .context("Adapter results exceed 3 MiB")?;
                if let Some(source) = &mut failure.source {
                    sources.check(source)?;
                }
            }
            if discover {
                ensure!(case.status == Status::Ready, "Unexpected run during discovery");
                let mut profiles = profiles.context("Missing profile list")?;
                ensure!(profiles.len() <= self.controller.profiles.len(), "Too many test profiles");
                profiles.sort_unstable();
                ensure!(
                    !profiles.windows(2).any(|p| p[0] == p[1])
                        && profiles.iter().all(|serial| self
                            .controller
                            .profiles
                            .iter()
                            .any(|p| p.serial == *serial))
                        && self
                            .controller
                            .profiles
                            .iter()
                            .all(|p| p.tag.is_some() || profiles.contains(&p.serial)),
                    "Invalid profile list"
                );
                for serial in &profiles {
                    *counts.entry(*serial).or_default() += 1;
                }
                allowed.insert(id.clone(), profiles);
            } else {
                ensure!(profiles.is_none(), "Unexpected profile list during run");
                let expected =
                    self.expected.remove(&id).context("Unexpected adapter test result")?;
                ensure!(case.source == expected, "Test location changed. Discover again.");
                if case.status == Status::Ready {
                    case.status = Status::Missing;
                }
            }
            ensure!(report.tests.insert(id, case).is_none(), "Duplicate test ID");
        }
        ensure!(self.expected.is_empty(), "Incomplete adapter results");
        if discover {
            report.adapter_index = Some(Arc::new(Index {
                generation: response.generation,
                sources: checked,
                allowed,
                counts,
            }));
        } else {
            ensure!(
                checked == self.sources,
                "Test sources changed during execution. Discover again."
            );
        }
        report.status = if discover {
            if report.tests.is_empty() {
                "No extension tests found"
            } else {
                "Discovered"
            }
        } else if report.tests.values().any(|case| case.status == Status::Failed) {
            "Failed"
        } else if report.tests.values().any(|case| case.status == Status::Missing) {
            "No result"
        } else {
            "Finished"
        };
        if self.coverage {
            let result = match response.coverage_error {
                Some(error) => Err(error.chars().take(2048).collect()),
                None => sources
                    .coverage(response.coverage.unwrap_or_default())
                    .map_err(|e| format!("{e:#}")),
            };
            report.coverage = Some(result);
        } else {
            ensure!(
                response.coverage.is_none() && response.coverage_error.is_none(),
                "Unrequested coverage report"
            );
        }
        Ok(report)
    }
}
