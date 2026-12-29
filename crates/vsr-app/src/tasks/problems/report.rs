use super::source::{Scope, Stamp};
use super::{output::Output, Plan, PREFIX};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use vsr_core::{Diagnostic, Position};
use vsr_editor::TextBuffer;
use vsr_workspace::task_matcher::Problem;

const MAX_FILES: usize = 96;
const MAX_ISSUES: usize = 512;
const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;

pub(super) struct Group {
    pub stamp: Stamp,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Default)]
pub(in crate::tasks) struct Report {
    pub(super) groups: BTreeMap<PathBuf, Group>,
    pub(super) enabled: bool,
    pub(super) warning: Option<String>,
    count: usize,
    read: u64,
}

impl Report {
    pub(in crate::tasks) fn warn(&mut self, reason: impl Into<String>) {
        self.enabled = true;
        self.warning.get_or_insert_with(|| reason.into());
    }

    pub(super) fn scan(
        mut self,
        plan: &Plan,
        step: usize,
        scope: Scope,
        output: Output,
    ) -> Result<Self, String> {
        self.enabled = true;
        let deadline = Instant::now() + Duration::from_secs(3);
        let task = &plan.steps[step];
        let matcher =
            task.matcher.as_ref().ok().and_then(Option::as_ref).ok_or("Missing matcher")?;
        if !scope.current(plan, step) {
            return Err("Task definition or folder changed. Problems discarded.".into());
        }
        if output.overflow {
            self.warn("Output limited to 2 MiB.");
        }
        let mut cache = HashMap::new();
        let mut remaining = MAX_SOURCE_BYTES - self.read;
        let mut matched = 0;
        let mut scanner = matcher.scanner();
        for line in output.lines() {
            if Instant::now() >= deadline {
                self.warn("Problem matching timed out.");
                break;
            }
            let Some(mut problem) = scanner.push(&line) else { continue };
            matched += 1;
            if matched > MAX_ISSUES * 2 || self.count >= MAX_ISSUES {
                self.warn("Problem limit reached.");
                break;
            }
            let Some(path) = scope.resolve(problem.file, problem.location) else {
                self.warn("Skipped missing or out-of-folder problem locations.");
                continue;
            };
            if (cache.len() >= MAX_FILES && !cache.contains_key(&path))
                || (self.groups.len() >= MAX_FILES && !self.groups.contains_key(&path))
            {
                self.warn("Problem file limit reached.");
                continue;
            }
            let Some((stamp, buffer)) = cache
                .entry(path.clone())
                .or_insert_with(|| scope.load(&path, &mut remaining))
                .as_ref()
            else {
                self.warn("Skipped changed, unsupported or oversized sources.");
                continue;
            };
            if !position(&mut problem, buffer) {
                self.warn("Skipped invalid problem locations.");
                continue;
            }
            let mut diagnostic = problem.diagnostic;
            let name = diagnostic.source.as_deref().unwrap_or("build");
            let label = task.label.chars().take(96).collect::<String>();
            diagnostic.source = Some(format!("{PREFIX}{name} · {label}"));
            let group = self
                .groups
                .entry(path)
                .or_insert_with(|| Group { stamp: stamp.clone(), diagnostics: Vec::new() });
            if group.stamp.snapshot != stamp.snapshot {
                self.warn("Source changed between build steps.");
                continue;
            }
            if !group.diagnostics.contains(&diagnostic) {
                group.diagnostics.push(diagnostic);
                self.count += 1;
            }
        }
        self.read = MAX_SOURCE_BYTES - remaining;
        if !scope.current(plan, step) {
            return Err("Task definition or folder changed. Problems discarded.".into());
        }
        Ok(self)
    }
}

fn position(problem: &mut Problem<'_>, buffer: &TextBuffer) -> bool {
    let range = &mut problem.diagnostic.range;
    let Position { line, character } = range.start;
    if line >= buffer.len_lines() {
        return false;
    }
    let width = buffer.line_len_chars(line);
    let column = if problem.utf16 {
        let column = buffer.utf16_col_to_char_col(line, character);
        if buffer.char_col_to_utf16_col(line, column) != character {
            return false;
        }
        column
    } else {
        character.min(width)
    };
    range.start.character = column;
    range.end = Position::new(line, column.saturating_add(1).min(width));
    true
}
