use crate::error::{Result, WorkspaceError};
use crate::glob::GlobFilter;
use crate::lock::{
    atomic_write_while_locked, coordination_lock_path, read_modify_write_if_some_locked,
    FileLockGuard,
};
use crate::snapshot::FileSnapshot;
use ignore::WalkBuilder;
use rayon::prelude::*;
pub use regex::escape as escape_literal;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

#[derive(Default)]
struct SiblingCache {
    names: BTreeMap<usize, (PathBuf, std::collections::HashSet<std::ffi::OsString>)>,
}

impl SiblingCache {
    fn contains(
        &mut self,
        depth: usize,
        path: &Path,
        candidate: &std::ffi::OsStr,
        cancel: Option<&AtomicBool>,
    ) -> Result<bool> {
        let Some(parent) = path.parent() else { return Ok(false) };
        let (dir, entries) = self.names.entry(depth).or_default();
        if dir != parent || dir.as_os_str().is_empty() {
            // Compare literal names, including hidden and ignored siblings.
            // Do not open an entry, resolve a link or interpret a template as a path.
            let mut names = std::collections::HashSet::new();
            for item in std::fs::read_dir(parent)? {
                if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                    return Err(WorkspaceError::Task("Cancelled sibling check".into()));
                }
                names.insert(item?.file_name());
            }
            *dir = parent.to_owned();
            *entries = names;
        }
        Ok(entries.contains(candidate))
    }

    /// The source bytes may be unchanged even though a new sibling now
    /// excludes the file or one of its parents. Never add new targets.
    fn check_target(
        &mut self,
        root: &Path,
        path: &Path,
        filter: &GlobFilter,
        cancel: Option<&AtomicBool>,
    ) -> Result<()> {
        for ancestor in path.ancestors().take_while(|p| *p != root) {
            let Ok(rel) = ancestor.strip_prefix(root) else { continue };
            let mut failure = None;
            let hidden = filter.sibling_matches(rel, |name| {
                match self.contains(rel.components().count(), ancestor, name, cancel) {
                    Ok(found) => found,
                    Err(error) => {
                        failure = Some(error);
                        true
                    }
                }
            });
            if let Some(error) = failure {
                return Err(error);
            }
            if hidden {
                return Err(WorkspaceError::Task(
                    "Excluded by a new sibling since preview. Run Preview again.".into(),
                ));
            }
        }
        Ok(())
    }
}

/// Default hard cap on returned search matches.
pub const DEFAULT_MAX_SEARCH_RESULTS: usize = 5_000;
/// Default maximum file size scanned during content search (4 MiB).
pub const DEFAULT_MAX_FILE_SIZE_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum displayed length (in bytes) of a single matching line snippet.
const MAX_LINE_PREVIEW_BYTES: usize = 512;
/// Directory names skipped unconditionally during default workspace scans.
const DEFAULT_SKIPPED_DIRS: &[&str] = &[".git", "target", "node_modules"];

/// Options configuring a parallel workspace content search.
#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub query: String,
    /// Literal directory inside the owning root. Globs stay root-relative.
    pub folder_scope: Option<PathBuf>,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub is_regex: bool,
    pub include_globs: Vec<String>,
    pub exclude_globs: Vec<String>,
    /// Complete exclusion patterns for canonical project roots with resource overrides.
    /// Other roots use exclude_globs. Per-query exclusions belong in both lists.
    pub folder_exclude_globs: BTreeMap<PathBuf, Vec<String>>,
    /// Workspace sibling conditions, and complete per-root replacements (possibly empty).
    pub sibling_exclude_globs: Vec<(String, String)>,
    pub folder_sibling_exclude_globs: BTreeMap<PathBuf, Vec<(String, String)>>,
    pub max_results: usize,
    pub max_file_size_bytes: u64,
    pub respect_gitignore: bool,
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            query: String::new(),
            folder_scope: None,
            case_sensitive: false,
            whole_word: false,
            is_regex: false,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
            folder_exclude_globs: BTreeMap::new(),
            sibling_exclude_globs: Vec::new(),
            folder_sibling_exclude_globs: BTreeMap::new(),
            max_results: DEFAULT_MAX_SEARCH_RESULTS,
            max_file_size_bytes: DEFAULT_MAX_FILE_SIZE_BYTES,
            respect_gitignore: true,
            cancel: None,
        }
    }
}

impl SearchOptions {
    fn exclude_for(&self, root: &Path) -> Result<GlobFilter> {
        if let Some(scope) = &self.folder_scope {
            check_folder(root, scope)?;
        }
        let rules = self.folder_exclude_globs.get(root).unwrap_or(&self.exclude_globs);
        let siblings =
            self.folder_sibling_exclude_globs.get(root).unwrap_or(&self.sibling_exclude_globs);
        GlobFilter::from_patterns(rules, false)?.with_siblings(siblings, false)
    }

    /// Convenience constructor for a literal search query.
    pub fn literal(query: impl Into<String>) -> Self {
        Self { query: query.into(), ..Self::default() }
    }
}

/// A single matching line produced by [`search_workspace`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResult {
    /// Absolute path of the matched file.
    pub path: PathBuf,
    /// 1-based line number.
    pub line: usize,
    /// 1-based column number (UTF-8 character offset of the first match on this line).
    pub column: usize,
    /// Text preview of the line without trailing line endings.
    pub line_text: String,
    /// Valid UTF-8 byte ranges `(start, end)` for the visible portions of matches.
    pub match_ranges: Vec<(usize, usize)>,
    /// Total matches on the original line, including those outside the preview.
    #[serde(default)]
    pub match_count: usize,
}

/// Summary returned by [`search_workspace`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchSummary {
    pub results: Vec<SearchResult>,
    pub truncated: bool,
    pub cancelled: bool,
    pub files_searched: usize,
}

/// A Quick Open file match scored against a user query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyFileMatch {
    pub path: PathBuf,
    pub relative_path: String,
    pub score: i64,
}

/// Preview of a single line change produced by [`search_workspace_replace_preview`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplacePreview {
    pub path: PathBuf,
    /// 1-based line number.
    pub line: usize,
    pub old_line: String,
    pub new_line: String,
    pub replacement_count: usize,
}

/// Summary returned by [`apply_workspace_replacements`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaceApplySummary {
    pub files_modified: usize,
    pub replacements_applied: usize,
    pub skipped_files: Vec<PathBuf>,
}

/// Per-file outcome of [`apply_workspace_replacements_checked`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplaceFileOutcome {
    /// Replacements were applied and the file was atomically rewritten.
    Applied {
        /// Number of replacements written to this file.
        replacements: usize,
    },
    /// File matched expectations but contains no matches; left untouched.
    NoMatches,
    /// File is binary or not valid UTF-8; left untouched.
    Skipped,
    /// File does not exist on disk. Nothing was written and the file was NOT recreated,
    /// even when the regex matches the empty string.
    Deleted,
    /// File content differs from the expected [`FileSnapshot`]; carries the fresh snapshot.
    Modified(FileSnapshot),
    /// I/O or locking failure while processing this file; no write was performed.
    Error(String),
}

/// Per-file result produced by [`apply_workspace_replacements_checked`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaceFileResult {
    pub path: PathBuf,
    pub outcome: ReplaceFileOutcome,
}

/// Summary returned by [`apply_workspace_replacements_checked`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedReplaceApplySummary {
    /// Structured per-file outcomes, sorted by path.
    pub results: Vec<ReplaceFileResult>,
    pub files_modified: usize,
    pub replacements_applied: usize,
    /// Whether cancellation was observed; when true, `results` may be a partial summary.
    #[serde(default)]
    pub cancelled: bool,
}

fn compile_search_regex(options: &SearchOptions) -> Result<Regex> {
    let base =
        if options.is_regex { options.query.clone() } else { escape_literal(&options.query) };
    let pattern = if options.whole_word { format!(r"\b(?:{base})\b") } else { base };
    RegexBuilder::new(&pattern)
        .case_insensitive(!options.case_sensitive)
        .build()
        .map_err(|source| WorkspaceError::InvalidRegex { pattern, source })
}

fn should_skip_dir(path: &Path, root: &Path) -> bool {
    if path == root {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    DEFAULT_SKIPPED_DIRS.contains(&name)
}

// Never silently broaden a stale scope or start a walker at a link.
fn check_folder(root: &Path, folder: &Path) -> Result<()> {
    let invalid = || WorkspaceError::Task("Search folder changed. Choose a folder again.".into());
    if !root.is_absolute() || !folder.starts_with(root) {
        return Err(invalid());
    }
    for path in folder.ancestors().filter(|p| p.is_absolute()).collect::<Vec<_>>().into_iter().rev()
    {
        if !path.symlink_metadata().is_ok_and(|m| crate::snapshot::regular_metadata(&m, true)) {
            return Err(invalid());
        }
    }
    if folder.canonicalize().map_err(|_| invalid())? != folder {
        return Err(invalid());
    }
    Ok(())
}

fn check_scoped_file(scope: Option<&Path>, path: &Path) -> Result<()> {
    if let Some(scope) = scope {
        check_folder(scope, path.parent().unwrap_or(Path::new("")))?;
    }
    Ok(())
}

fn collect_candidate_files(
    root: &Path,
    include: &GlobFilter,
    exclude: &GlobFilter,
    search: Option<&SearchOptions>,
    max_files: Option<usize>,
    cancel: Option<&Arc<AtomicBool>>,
) -> (Vec<PathBuf>, bool) {
    let respect_gitignore = search.is_none_or(|opts| opts.respect_gitignore);
    let max_file_size_bytes = search.map(|opts| opts.max_file_size_bytes);
    let scope = search.and_then(|opts| opts.folder_scope.clone());
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .ignore(respect_gitignore)
        .git_ignore(respect_gitignore)
        .git_global(respect_gitignore)
        .git_exclude(respect_gitignore)
        .parents(respect_gitignore)
        .filter_entry({
            let root = root.to_path_buf();
            let exclude = exclude.clone();
            // Only conditional hits need a directory listing. Cache the last
            // directory per depth so a descent doesn't re-read all parent names.
            let siblings = std::sync::Mutex::new(SiblingCache::default());
            let cancelled = cancel.cloned();
            move |entry| {
                let path = entry.path();
                if path == root
                    || cancelled.as_ref().is_some_and(|flag| flag.load(Ordering::Relaxed))
                {
                    return true;
                }
                // Visit only the ancestor chain and the chosen subtree.
                // Starting at the root retains ignore files and exclusions
                // on the ancestors of the selected directory.
                if scope.as_ref().is_some_and(|folder| {
                    !(path.starts_with(folder)
                        || folder.starts_with(path)
                            && entry.file_type().is_some_and(|t| t.is_dir()))
                }) {
                    return false;
                }
                if entry.file_type().is_some_and(|ft| ft.is_dir()) && should_skip_dir(path, &root) {
                    return false;
                }
                let rel = path.strip_prefix(&root).unwrap_or(path);
                !exclude.is_excluded(rel)
                    && !exclude.sibling_matches(rel, |name| {
                        siblings
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .contains(entry.depth(), path, name, cancelled.as_deref())
                            .unwrap_or(true)
                    })
            }
        });

    let mut files = Vec::new();
    let mut cancelled = false;

    for dent in builder.build().flatten() {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            cancelled = true;
            break;
        }
        let Some(ft) = dent.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let path = dent.path();
        if search
            .and_then(|opts| opts.folder_scope.as_ref())
            .is_some_and(|dir| !path.starts_with(dir))
        {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap_or(path);

        if !include.is_empty() && !include.is_match(rel) {
            continue;
        }
        if let Some(max_size) = max_file_size_bytes {
            if let Ok(meta) = dent.metadata() {
                if meta.len() > max_size {
                    continue;
                }
            }
        }

        files.push(path.to_path_buf());
        if let Some(limit) = max_files {
            if files.len() >= limit {
                break;
            }
        }
    }

    (files, cancelled)
}

fn is_probably_binary(bytes: &[u8]) -> bool {
    let sample_len = bytes.len().min(8 * 1024);
    bytes[..sample_len].contains(&0)
}

fn preview_window(line: &str, first: regex::Match<'_>) -> std::ops::Range<usize> {
    let context = MAX_LINE_PREVIEW_BYTES.saturating_sub(first.len()) / 2;
    let start = first.start().saturating_sub(context);
    let start =
        line.ceil_char_boundary(start.min(line.len().saturating_sub(MAX_LINE_PREVIEW_BYTES)));
    let end = line.floor_char_boundary((start + MAX_LINE_PREVIEW_BYTES).min(line.len()));
    start..end
}

/// Perform a parallel content search across `root` using `ignore::WalkBuilder` and `rayon`.
///
/// Honors `.gitignore` (when `respect_gitignore` is `true`), unconditionally skips `.git`,
/// `target`, and `node_modules`, applies `include_globs` / `exclude_globs` with
/// `literal_separator(true)`, caps results at `max_results`, and checks `cancel` cooperatively.
pub fn search_workspace(root: &Path, options: &SearchOptions) -> Result<SearchSummary> {
    if !root.is_dir() {
        return Err(WorkspaceError::NotADirectory(root.to_path_buf()));
    }
    if options.query.is_empty() || options.max_results == 0 {
        return Ok(SearchSummary::default());
    }

    let regex = compile_search_regex(options)?;
    let include = GlobFilter::from_patterns(&options.include_globs, false)?;
    let exclude = options.exclude_for(root)?;

    let (files, walk_cancelled) = collect_candidate_files(
        root,
        &include,
        &exclude,
        Some(options),
        None,
        options.cancel.as_ref(),
    );

    if walk_cancelled {
        return Ok(SearchSummary {
            results: Vec::new(),
            truncated: false,
            cancelled: true,
            files_searched: 0,
        });
    }

    let found_count = AtomicUsize::new(0);
    let files_searched = AtomicUsize::new(0);
    let cancelled = AtomicBool::new(false);
    let truncated = AtomicBool::new(false);
    let max_results = options.max_results;
    let cancel_flag = options.cancel.as_deref();

    let mut per_file_results: Vec<Vec<SearchResult>> = files
        .par_iter()
        .filter_map(|path| {
            if cancel_flag.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                cancelled.store(true, Ordering::Relaxed);
                return None;
            }
            if found_count.load(Ordering::Relaxed) >= max_results {
                truncated.store(true, Ordering::Relaxed);
                return None;
            }

            let buf = crate::snapshot::read_regular(path, options.max_file_size_bytes).ok()?;
            if is_probably_binary(&buf) {
                return None;
            }
            let Ok(text) = std::str::from_utf8(&buf) else {
                return None;
            };

            files_searched.fetch_add(1, Ordering::Relaxed);

            let mut matches_in_file = Vec::new();
            for (line_idx, raw_line) in without_bom(text).lines().enumerate() {
                if cancel_flag.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                    cancelled.store(true, Ordering::Relaxed);
                    break;
                }

                let mut matches = regex.find_iter(raw_line);
                let Some(first) = matches.next() else {
                    continue;
                };

                let prev = found_count.fetch_add(1, Ordering::Relaxed);
                if prev >= max_results {
                    truncated.store(true, Ordering::Relaxed);
                    break;
                }

                let column = raw_line[..first.start()].chars().count() + 1;
                let window = preview_window(raw_line, first);
                let mut match_ranges = Vec::new();
                let mut match_count = 0;
                for m in std::iter::once(first).chain(matches) {
                    match_count += 1;
                    if m.start() < window.end || (m.is_empty() && m.start() == window.end) {
                        match_ranges.push((
                            m.start() - window.start,
                            m.end().min(window.end) - window.start,
                        ));
                    }
                }

                matches_in_file.push(SearchResult {
                    path: path.clone(),
                    line: line_idx + 1,
                    column,
                    line_text: raw_line[window].to_owned(),
                    match_ranges,
                    match_count,
                });
            }

            (!matches_in_file.is_empty()).then_some(matches_in_file)
        })
        .collect();

    let mut results = Vec::new();
    for mut chunk in per_file_results.drain(..) {
        results.append(&mut chunk);
    }
    results.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
    if results.len() > max_results {
        results.truncate(max_results);
        truncated.store(true, Ordering::Relaxed);
    }

    Ok(SearchSummary {
        results,
        truncated: truncated.load(Ordering::Relaxed),
        cancelled: cancelled.load(Ordering::Relaxed),
        files_searched: files_searched.load(Ordering::Relaxed),
    })
}

/// Build a sorted file index for Quick Open (`Ctrl+P`).
pub fn index_workspace_files(
    root: &Path,
    exclude_globs: &[String],
    max_files: usize,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<PathBuf>> {
    let exclude = GlobFilter::from_patterns(exclude_globs, false)?;
    index_workspace_files_filtered(root, &exclude, max_files, cancel)
}

/// Quick Open uses the same conditional exclusions as a workspace search.
pub fn index_workspace_files_filtered(
    root: &Path,
    exclude: &GlobFilter,
    max_files: usize,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<PathBuf>> {
    if !root.is_dir() {
        return Err(WorkspaceError::NotADirectory(root.to_path_buf()));
    }
    let include = GlobFilter::empty();
    let (mut files, _cancelled) =
        collect_candidate_files(root, &include, exclude, None, Some(max_files), cancel);
    files.sort_by(|a, b| {
        let ra = a.strip_prefix(root).unwrap_or(a);
        let rb = b.strip_prefix(root).unwrap_or(b);
        ra.cmp(rb)
    });
    Ok(files)
}

/// Fuzzy-filter and rank workspace files for Quick Open (`Ctrl+P`).
pub fn fuzzy_filter_files(
    files: &[PathBuf],
    root: &Path,
    query: &str,
    limit: usize,
) -> Vec<FuzzyFileMatch> {
    fuzzy_filter_files_by(files, query, limit, |path| {
        path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
    })
}

/// Rank using the workspace's display paths while preserving the original
/// filesystem targets. Display paths use forward slashes.
pub fn fuzzy_filter_files_by(
    files: &[PathBuf],
    query: &str,
    limit: usize,
    display_path: impl FnMut(&Path) -> String,
) -> Vec<FuzzyFileMatch> {
    fuzzy_filter_files_iter_by(files.iter().map(PathBuf::as_path), query, limit, display_path)
}

/// Rank a stream of borrowed filesystem targets after any scope or exclusion
/// filters. For a nonzero limit, visit every path and format it once in input order.
pub fn fuzzy_filter_files_iter_by<'a>(
    files: impl IntoIterator<Item = &'a Path>,
    query: &str,
    limit: usize,
    mut display_path: impl FnMut(&Path) -> String,
) -> Vec<FuzzyFileMatch> {
    if limit == 0 {
        return Vec::new();
    }
    let q = query.trim().to_lowercase();
    // Smaller keys rank first, so the max-heap exposes the worst retained hit.
    // The unique input index preserves stable ties before any path comparison.
    // Grow on demand: the caller may request usize::MAX or supply a sparse filter.
    let mut best = BinaryHeap::new();
    for (index, path) in files.into_iter().enumerate() {
        let label = display_path(path);
        let score = if q.is_empty() {
            0
        } else if let Some(score) = fuzzy_score(&label, &q) {
            score
        } else {
            continue;
        };
        let hit = (Reverse(score), label.len(), label, index, path);
        if best.len() < limit {
            best.push(hit);
        } else if let Some(mut worst) = best.peek_mut() {
            if hit < *worst {
                *worst = hit;
            }
        }
    }
    best.into_sorted_vec()
        .into_iter()
        .map(|(Reverse(score), _, relative_path, _, path)| FuzzyFileMatch {
            path: path.to_owned(),
            relative_path,
            score,
        })
        .collect()
}

fn fuzzy_score(candidate: &str, query_lower: &str) -> Option<i64> {
    score_with_matches(candidate, query_lower, |_| {})
}

/// Replay the scorer only for displayed rows. Offsets refer to the original
/// UTF-8 path, even if a lowercase mapping expands one scalar into several.
#[must_use]
pub fn fuzzy_file_ranges(candidate: &str, query: &str) -> Option<Vec<std::ops::Range<usize>>> {
    use std::ops::Range;
    fn append(ranges: &mut Vec<Range<usize>>, next: Range<usize>) {
        if let Some(last) = ranges.last_mut().filter(|last| last.end == next.start) {
            last.end = next.end;
        } else {
            ranges.push(next);
        }
    }

    let query = query.trim();
    let mut lower = Vec::new();
    if query.is_empty() {
        return Some(lower);
    }
    score_with_matches(candidate, &query.to_lowercase(), |hit| append(&mut lower, hit))?;
    if candidate.is_ascii() {
        return Some(lower);
    }
    let mut original = Vec::with_capacity(lower.len());
    let mut hits = lower.into_iter().peekable();
    let mut start = 0;
    for (offset, ch) in candidate.char_indices() {
        let Some(hit) = hits.peek() else { break };
        // Context-sensitive Greek final sigma has the same width as sigma.
        let end = start + ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if hit.start < end {
            append(&mut original, offset..offset + ch.len_utf8());
        }
        while hits.next_if(|range| range.end <= end).is_some() {}
        start = end;
    }
    Some(original)
}

fn score_with_matches(
    candidate: &str,
    query_lower: &str,
    mut hit: impl FnMut(std::ops::Range<usize>),
) -> Option<i64> {
    let cand_lower = candidate.to_lowercase();
    let file_name_start = cand_lower.rfind('/').map_or(0, |i| i + 1);
    // Reserve the first two ranks before truncation. An early fuzzy hit
    // inside a directory must never hide an exact name in a deep folder.
    if cand_lower == query_lower {
        hit(0..cand_lower.len());
        return Some(i64::MAX);
    }
    if &cand_lower[file_name_start..] == query_lower {
        hit(file_name_start..cand_lower.len());
        return Some(i64::MAX - 1);
    }
    let mut score = 0i64;
    let mut search_from = 0usize;
    let mut prev_match_end = None;

    for qch in query_lower.chars() {
        let slice = &cand_lower[search_from..];
        let rel_idx = slice.find(qch)?;
        let abs_idx = search_from + rel_idx;

        score += 10;
        if abs_idx >= file_name_start {
            score += 8;
        }
        if abs_idx == file_name_start {
            score += 15;
        } else if abs_idx > 0 {
            let prev_byte = cand_lower.as_bytes()[abs_idx - 1];
            if matches!(prev_byte, b'/' | b'_' | b'-' | b'.' | b' ') {
                score += 12;
            }
        }
        if prev_match_end == Some(abs_idx) {
            score += 14;
        }

        search_from = abs_idx + qch.len_utf8();
        hit(abs_idx..search_from);
        prev_match_end = Some(search_from);
    }

    // Prefer shorter relative paths slightly on ties.
    score -= (candidate.len() as i64) / 8;
    Some(score)
}

/// A complete preview built from the same reads as its conflict baselines.
/// A cancelled or oversized preview never yields an actionable partial plan.
#[derive(Debug, Clone, Default)]
pub struct ReplacePlan {
    pub folder_scope: Option<PathBuf>,
    pub changes: Vec<ReplacePreview>,
    pub snapshots: BTreeMap<PathBuf, FileSnapshot>,
    /// Exact conditional rules that were in effect when this plan was created.
    pub sibling_filters: BTreeMap<PathBuf, GlobFilter>,
}

// Bound the retained before/after text independently of the number of matching
// rows. A zero-width expression may insert text at every character.
const MAX_PREVIEW_BYTES: usize = 32 * 1024 * 1024;

fn oversized() -> WorkspaceError {
    WorkspaceError::Task(
        "Replacement preview exceeds 32 MiB. Narrow the search or use a shorter replacement."
            .into(),
    )
}

fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn line_change(
    line: &str,
    regex: &Regex,
    replacement: &str,
    expand: bool,
) -> Result<Option<(String, usize)>> {
    let mut result = String::new();
    let mut from = 0;
    let mut count = 0;
    let references = if expand { replacement.matches('$').count() } else { 0 };
    for captures in regex.captures_iter(line) {
        let found = captures.get(0).expect("a match always has group zero");
        result.push_str(&line[from..found.start()]);
        // Each capture is at most the complete match. Check before expanding
        // a replacement which repeats a large capture many times.
        let bound = replacement.len().saturating_add(references.saturating_mul(found.len()));
        if result.len().saturating_add(bound) > MAX_PREVIEW_BYTES {
            return Err(oversized());
        }
        if references == 0 {
            result.push_str(replacement);
        } else {
            captures.expand(replacement, &mut result);
        }
        count += 1;
        from = found.end();
    }
    if count == 0 {
        return Ok(None);
    }
    result.push_str(&line[from..]);
    if result.len() > MAX_PREVIEW_BYTES {
        return Err(oversized());
    }
    Ok(Some((result, count)))
}

/// Assemble only reviewed line bodies. Preserve the BOM, mixed line endings
/// and a missing final newline byte for byte. Like `str::lines`, do not create
/// a phantom empty row after a terminal newline.
fn rewrite_lines(
    text: &str,
    mut change: impl FnMut(usize, &str) -> Result<Option<(String, usize)>>,
) -> Result<Option<(Vec<u8>, usize)>> {
    let body = without_bom(text);
    let mut at = text.len() - body.len();
    let mut copied = 0;
    let mut output = Vec::new();
    let mut applied = 0;
    let bytes = text.as_bytes();
    for (index, part) in body.split_inclusive('\n').enumerate() {
        let line = part.strip_suffix("\r\n").or_else(|| part.strip_suffix('\n')).unwrap_or(part);
        if let Some((new_line, count)) = change(index + 1, line)? {
            output.extend_from_slice(&bytes[copied..at]);
            output.extend_from_slice(new_line.as_bytes());
            if output.len() > MAX_PREVIEW_BYTES {
                return Err(oversized());
            }
            copied = at + line.len();
            applied += count;
        }
        at += part.len();
    }
    if applied == 0 {
        return Ok(None);
    }
    output.extend_from_slice(&bytes[copied..]);
    Ok(Some((output, applied)))
}

/// Preview workspace-wide search-and-replace line diffs without writing.
/// Regex replacements support capture groups. Literal replacements keep `$` verbatim.
pub fn search_workspace_replace_preview(
    root: &Path,
    options: &SearchOptions,
    replacement: &str,
) -> Result<Vec<ReplacePreview>> {
    Ok(preview_replacements(&[root.to_owned()], options, replacement)?.changes)
}

/// Use one line and memory budget for all folders. Refuse a partial preview
/// rather than offering to replace unseen matches in a partially scanned file.
pub fn preview_replacements(
    roots: &[PathBuf],
    options: &SearchOptions,
    replacement: &str,
) -> Result<ReplacePlan> {
    let mut plan = ReplacePlan { folder_scope: options.folder_scope.clone(), ..Default::default() };
    if options.query.is_empty() || options.max_results == 0 {
        return Ok(plan);
    }
    let regex = compile_search_regex(options)?;
    let include = GlobFilter::from_patterns(&options.include_globs, false)?;
    let cancelled = || options.cancel.as_deref().is_some_and(|flag| flag.load(Ordering::Relaxed));
    let mut remaining = MAX_PREVIEW_BYTES;

    if let Some(scope) = &options.folder_scope {
        if roots.iter().filter(|root| scope.starts_with(root)).count() != 1 {
            return Err(WorkspaceError::Task("Choose a folder inside one workspace root.".into()));
        }
    }
    for root in roots {
        if options.folder_scope.as_ref().is_some_and(|scope| !scope.starts_with(root)) {
            continue;
        }
        if !root.is_dir() {
            return Err(WorkspaceError::NotADirectory(root.clone()));
        }
        let exclude = options.exclude_for(root)?;
        let (files, stopped) = collect_candidate_files(
            root,
            &include,
            &exclude,
            Some(options),
            None,
            options.cancel.as_ref(),
        );
        if stopped {
            return Ok(ReplacePlan::default());
        }
        if !exclude.sibling_patterns().is_empty() && !files.is_empty() {
            plan.sibling_filters.insert(root.clone(), exclude);
        }
        for path in files {
            if cancelled() {
                return Ok(ReplacePlan::default());
            }
            if plan.snapshots.contains_key(&path) {
                continue;
            }
            let Ok((bytes, snapshot)) = FileSnapshot::read(&path) else { continue };
            if snapshot.size > options.max_file_size_bytes || is_probably_binary(&bytes) {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&bytes) else { continue };
            let first = plan.changes.len();
            for (index, line) in without_bom(text).lines().enumerate() {
                if cancelled() {
                    return Ok(ReplacePlan::default());
                }
                let Some((new_line, replacement_count)) =
                    line_change(line, &regex, replacement, options.is_regex)?
                else {
                    continue;
                };
                if plan.changes.len() >= options.max_results {
                    return Err(WorkspaceError::Task(format!(
                        "More than {} matching lines. Narrow the search before replacing.",
                        options.max_results
                    )));
                }
                remaining =
                    remaining.checked_sub(line.len() + new_line.len()).ok_or_else(oversized)?;
                plan.changes.push(ReplacePreview {
                    path: path.clone(),
                    line: index + 1,
                    old_line: line.to_owned(),
                    new_line,
                    replacement_count,
                });
            }
            if plan.changes.len() != first {
                plan.snapshots.insert(path, snapshot);
            }
        }
    }
    Ok(plan)
}

impl ReplacePlan {
    /// Consume exactly the reviewed edits. No query or replacement text is
    /// taken from a mutable UI field and no new file is discovered at apply time.
    pub fn apply(self, cancel: Option<&AtomicBool>) -> Result<CheckedReplaceApplySummary> {
        let mut by_file: BTreeMap<PathBuf, Vec<ReplacePreview>> = BTreeMap::new();
        for row in self.changes {
            by_file.entry(row.path.clone()).or_default().push(row);
        }
        if !by_file.keys().eq(self.snapshots.keys()) {
            return Err(WorkspaceError::Task("Incomplete preview. Run Preview again.".into()));
        }
        let mut siblings = SiblingCache::default();
        Ok(apply_checked(&self.snapshots, self.folder_scope.as_deref(), cancel, |path, text| {
            if !self.sibling_filters.is_empty() {
                if let Some((root, filter)) =
                    path.ancestors().find_map(|p| self.sibling_filters.get_key_value(p))
                {
                    siblings.check_target(root, path, filter, cancel)?;
                }
            }
            let mut rows = by_file.remove(path).unwrap_or_default().into_iter().peekable();
            let mismatch = || WorkspaceError::Task("Preview changed. Run Preview again.".into());
            let update = rewrite_lines(text, |number, line| {
                if rows.peek().is_none_or(|row| row.line != number) {
                    return Ok(None);
                }
                let row = rows.next().ok_or_else(mismatch)?;
                if row.old_line != line || row.replacement_count == 0 {
                    return Err(mismatch());
                }
                Ok(Some((row.new_line, row.replacement_count)))
            })?;
            if rows.next().is_some() {
                return Err(mismatch());
            }
            Ok(update)
        }))
    }
}

/// Apply workspace-wide replacements across matching files using locked atomic writes.
///
/// Keeps the coordination lock for the entire read, line replacement and
/// atomic rename cycle. Interactive callers should use [`ReplacePlan::apply`].
pub fn apply_workspace_replacements(
    root: &Path,
    options: &SearchOptions,
    replacement: &str,
) -> Result<ReplaceApplySummary> {
    if !root.is_dir() {
        return Err(WorkspaceError::NotADirectory(root.to_path_buf()));
    }
    if options.query.is_empty() {
        return Ok(ReplaceApplySummary::default());
    }

    let regex = compile_search_regex(options)?;
    let include = GlobFilter::from_patterns(&options.include_globs, false)?;
    let exclude = options.exclude_for(root)?;

    let (files, cancelled) = collect_candidate_files(
        root,
        &include,
        &exclude,
        Some(options),
        None,
        options.cancel.as_ref(),
    );
    if cancelled {
        return Ok(ReplaceApplySummary::default());
    }

    let mut summary = ReplaceApplySummary::default();
    let cancel = options.cancel.as_deref();

    for path in files {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            break;
        }

        let mut count_in_file = 0usize;
        let mut skipped = false;
        check_scoped_file(options.folder_scope.as_deref(), &path)?;
        let wrote = read_modify_write_if_some_locked(&path, |bytes| {
            if is_probably_binary(bytes) {
                skipped = true;
                return Ok(None);
            }
            let Ok(text) = std::str::from_utf8(bytes) else {
                skipped = true;
                return Ok(None);
            };
            let change = rewrite_lines(text, |_, line| {
                line_change(line, &regex, replacement, options.is_regex)
            })?;
            if change.is_some() {
                check_scoped_file(options.folder_scope.as_deref(), &path)?;
            }
            Ok(change.map(|(bytes, count)| {
                count_in_file = count;
                bytes
            }))
        })?;

        if skipped {
            summary.skipped_files.push(path);
        } else if wrote && count_in_file > 0 {
            summary.files_modified += 1;
            summary.replacements_applied += count_in_file;
        }
    }

    Ok(summary)
}

/// Like [`apply_workspace_replacements`], but refuses to overwrite files that changed
/// externally after preview.
///
/// `expected` maps file paths (as produced by the workspace walk, i.e. `root`-joined) to the
/// [`FileSnapshot`] captured when the preview was shown. Only these expected/previewed paths are
/// processed; walking the workspace never adds new targets. For every expected file, including
/// one externally deleted after preview, the per-file coordination lock is held across the whole
/// check -> read -> replace -> atomic rename cycle:
///
/// - [`crate::ExternalChangeStatus::Modified`] / [`crate::ExternalChangeStatus::Deleted`] relative to the
///   expected snapshot yield [`ReplaceFileOutcome::Modified`] / [`ReplaceFileOutcome::Deleted`]
///   and no write is performed.
/// - A file that disappears before it is read yields [`ReplaceFileOutcome::Deleted`]; it is
///   never recreated, even for regexes that match the empty string.
/// - Files without an expected snapshot are never processed.
///
/// If `options.cancel` is set, processing stops between files and the returned summary has
/// [`CheckedReplaceApplySummary::cancelled`] set to `true`; its results contain only completed
/// per-file outcomes, making a partial result observable to the caller.
///
/// Hard setup failures (invalid regex/globs, missing root) return `Err`; per-file failures are
/// reported as [`ReplaceFileOutcome::Error`].
pub fn apply_workspace_replacements_checked(
    root: &Path,
    options: &SearchOptions,
    replacement: &str,
    expected: &BTreeMap<PathBuf, FileSnapshot>,
) -> Result<CheckedReplaceApplySummary> {
    if !root.is_dir() {
        return Err(WorkspaceError::NotADirectory(root.to_path_buf()));
    }

    let mut summary = CheckedReplaceApplySummary::default();
    let cancel = options.cancel.as_deref();
    if options.query.is_empty() {
        summary.cancelled = cancel.is_some_and(|flag| flag.load(Ordering::Relaxed));
        return Ok(summary);
    }

    let regex = compile_search_regex(options)?;
    // Preserve setup validation for glob options, but do not use them to add targets: the
    // preview snapshot map is the sole authority for checked replacements.
    let _include = GlobFilter::from_patterns(&options.include_globs, false)?;
    let _exclude = options.exclude_for(root)?;

    Ok(apply_checked(expected, options.folder_scope.as_deref(), cancel, |_, text| {
        rewrite_lines(text, |_, line| line_change(line, &regex, replacement, options.is_regex))
    }))
}

type TextUpdate = Option<(Vec<u8>, usize)>;

fn apply_checked(
    expected: &BTreeMap<PathBuf, FileSnapshot>,
    scope: Option<&Path>,
    cancel: Option<&AtomicBool>,
    mut edit: impl FnMut(&Path, &str) -> Result<TextUpdate>,
) -> CheckedReplaceApplySummary {
    let mut summary = CheckedReplaceApplySummary::default();

    for (path, snapshot) in expected {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            summary.cancelled = true;
            break;
        }
        let outcome = match apply_checked_to_file(path, snapshot, scope, |text| edit(path, text)) {
            Ok(outcome) => outcome,
            Err(err) => ReplaceFileOutcome::Error(err.to_string()),
        };
        if let ReplaceFileOutcome::Applied { replacements } = &outcome {
            summary.files_modified += 1;
            summary.replacements_applied += *replacements;
        }
        summary.results.push(ReplaceFileResult { path: path.clone(), outcome });
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            summary.cancelled = true;
            break;
        }
    }

    // Also observe cancellation that arrives while the final file is being processed.
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        summary.cancelled = true;
    }
    summary
}

/// Checked single-file replacement cycle. The coordination lock is held for the entire
/// snapshot check, read, and atomic write so no cooperating writer can slip in between.
fn apply_checked_to_file(
    path: &Path,
    expected: &FileSnapshot,
    scope: Option<&Path>,
    edit: impl FnOnce(&str) -> Result<TextUpdate>,
) -> Result<ReplaceFileOutcome> {
    check_scoped_file(scope, path)?;
    let lock_path = coordination_lock_path(path);
    let _guard = FileLockGuard::lock_exclusive(&lock_path)?;

    // A coordination lock can block and does not pin the directory tree.
    // Check again after waiting and after evaluating sibling rules and edits.
    check_scoped_file(scope, path)?;
    let (bytes, current) = match FileSnapshot::read(path) {
        Ok(value) => value,
        Err(WorkspaceError::NotFound(_)) => return Ok(ReplaceFileOutcome::Deleted),
        Err(error) => return Err(error),
    };
    if !current.same_contents(expected) {
        return Ok(ReplaceFileOutcome::Modified(current));
    }

    if is_probably_binary(&bytes) {
        return Ok(ReplaceFileOutcome::Skipped);
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(ReplaceFileOutcome::Skipped);
    };
    let Some((updated, replacements)) = edit(text)? else {
        return Ok(ReplaceFileOutcome::NoMatches);
    };
    check_scoped_file(scope, path)?;
    atomic_write_while_locked(path, &updated)?;
    Ok(ReplaceFileOutcome::Applied { replacements })
}

#[cfg(all(test, unix))]
#[test]
fn find_in_folder_rechecks_ancestors_after_computing_the_edit() -> Result<()> {
    use std::{fs, os::unix::fs::symlink};

    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let folder = root.join("selected");
    let other = root.join("other");
    let moved = root.join("moved");
    let relative = "sub/file.txt";
    for dir in [&folder, &other] {
        fs::create_dir_all(dir.join("sub"))?;
        fs::write(dir.join(relative), "needle")?;
    }
    let path = folder.join(relative);
    let snapshot = FileSnapshot::capture(&path)?;
    let result = apply_checked_to_file(&path, &snapshot, Some(&folder), |_| {
        fs::rename(&folder, &moved)?;
        symlink(&other, &folder)?;
        Ok(Some((b"done".to_vec(), 1)))
    });
    assert!(matches!(result, Err(WorkspaceError::Task(_))));
    assert_eq!(fs::read_to_string(other.join(relative))?, "needle");
    assert_eq!(fs::read_to_string(moved.join(relative))?, "needle");
    Ok(())
}

#[cfg(test)]
mod quick_open_tests;
