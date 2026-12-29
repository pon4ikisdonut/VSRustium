use super::{visible, Choice, TabContent, VsrAppState};
use crate::tasks::problems;
use std::collections::HashSet;
use std::path::{Component, Path};
use vsr_core::{Diagnostic, DiagnosticSeverity};

const MAX_REPORTS: usize = 32768;

pub(super) fn root<'a>(state: &'a VsrAppState, path: &Path) -> Option<&'a Path> {
    if !path.is_absolute() || state.remote.contains_path(path) {
        return None;
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return None;
    }
    let base = state
        .folders
        .iter()
        .map(|(folder, _)| folder)
        .chain(state.workspace_root.iter())
        .filter(|p| path.starts_with(p))
        .max_by_key(|folder| folder.as_os_str().len())?;
    let rest = path.strip_prefix(base).ok()?;
    if rest.as_os_str().is_empty() || rest.as_os_str().len()>4096
        || rest.components().count()>96
        || !rest.components().all(|c|matches!(c,Component::Normal(name) if name.to_str().is_some_and(super::super::rename::valid_name))){
        return None;
    }
    Some(base)
}

struct Item<'a> {
    path: Option<&'a Path>,
    tab: Option<u64>,
    index: usize,
    report: &'a Diagnostic,
}

fn file_key(path: Option<&Path>, tab: Option<u64>) -> (Option<&Path>, Option<u64>) {
    (path, if path.is_some() { None } else { tab })
}

pub(super) fn choose<'a>(
    state: &'a VsrAppState,
    forward: bool,
    all_files: bool,
) -> Result<Choice, &'static str> {
    let doc = state.active_doc().ok_or("Open a text editor to visit problems.")?;
    let here = file_key(doc.path.as_deref(), state.active_tab);
    let cursor = doc.cursor_position();
    let mut list = vec![];
    let mut open = HashSet::new();
    let mut remaining = MAX_REPORTS;
    let mut add = |path: Option<&'a Path>, tab, reports: &'a [Diagnostic]| {
        remaining = remaining
            .checked_sub(reports.len())
            .ok_or("Too many problems. Try Alt+F8 in one editor.")?;
        for (index, report) in reports.iter().enumerate() {
            if report.severity == DiagnosticSeverity::Hint || report.range.start > report.range.end
            {
                continue;
            }
            if problems::owns(report) && path.and_then(|path| root(state, path)).is_none() {
                continue;
            }
            if [Some(&report.message), report.source.as_ref(), report.code.as_ref()]
                .into_iter()
                .flatten()
                .any(|s| s.len() > 65536)
            {
                continue;
            }
            list.push(Item { path, tab, index, report });
        }
        Ok::<(), &'static str>(())
    };
    for tab in &state.tabs {
        let TabContent::Editor(editor) = &tab.content else { continue };
        if !all_files && state.active_tab != Some(tab.id) {
            continue;
        }
        let path = editor.path.as_deref();
        if let Some(path) = path {
            open.insert(path);
        }
        add(path, Some(tab.id), &editor.diagnostics)?;
    }
    if all_files {
        for (path, reports) in &state.workspace_diagnostics {
            if !reports.is_empty() && !open.contains(path.as_path()) && root(state, path).is_some()
            {
                add(Some(path), None, reports)?;
            }
        }
    }
    if list.is_empty() {
        return Err(if all_files {
            "No problems in open editors or local project files."
        } else {
            "No problems in this editor."
        });
    }
    list.sort_unstable_by_key(|i| {
        (
            file_key(i.path, i.tab),
            i.report.range.start,
            i.report.range.end,
            i.report.severity,
            i.index,
        )
    });
    let n = list.len();
    // Keep the current row when switching between F8 and Alt+F8. A failed
    // read has no banner, but must not block later files on every press.
    let previous = visible(state)
        .or_else(|| {
            let (origin, choice) = state.markers.unavailable.as_ref()?;
            (origin.current(state) && choice.current(state)).then_some(choice)
        })
        .and_then(|v| {
            list.iter().position(|item| {
                item.tab == v.tab && item.path == v.path.as_deref() && item.index == v.index
            })
        });
    let index = if let Some(prev) = previous {
        if forward {
            (prev + 1) % n
        } else {
            (prev + n - 1) % n
        }
    } else {
        let at = |item: &Item<'_>| {
            let r = item.report.range;
            item.tab == state.active_tab
                && (r.start == cursor || (r.start < cursor && cursor < r.end))
        };
        if forward {
            list.iter()
                .position(at)
                .or_else(|| {
                    list.iter().position(|i| {
                        (file_key(i.path, i.tab), i.report.range.start) > (here, cursor)
                    })
                })
                .unwrap_or(0)
        } else {
            list.iter()
                .rposition(at)
                .or_else(|| {
                    list.iter().rposition(|i| {
                        (file_key(i.path, i.tab), i.report.range.start) < (here, cursor)
                    })
                })
                .unwrap_or(n - 1)
        }
    };
    let item = &list[index];
    let d = item.report;
    Ok(Choice {
        tab: item.tab,
        path: item.path.map(Path::to_owned),
        index: item.index,
        report: d.clone(),
        count: (index + 1, n),
        all_files,
    })
}
