use crate::error::{Result, WorkspaceError};
use crate::glob::GlobFilter;
use crate::lock::{coordination_lock_path, read_modify_write_if_some_locked, FileLockGuard};
use crate::snapshot::{check_external_modification, ExternalChangeStatus, FileSnapshot};
use ignore::WalkBuilder;
use rayon::prelude::*;
use regex::{NoExpand, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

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
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub is_regex: bool,
    pub include_globs: Vec<String>,
    pub exclude_globs: Vec<String>,
    pub max_results: usize,
    pub max_file_size_bytes: u64,
    pub respect_gitignore: bool,
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            query: String::new(),
            case_sensitive: false,
            whole_word: false,
            is_regex: false,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
            max_results: DEFAULT_MAX_SEARCH_RESULTS,
            max_file_size_bytes: DEFAULT_MAX_FILE_SIZE_BYTES,
            respect_gitignore: true,
            cancel: None,
        }
    }
}

impl SearchOptions {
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
    let base = if options.is_regex { options.query.clone() } else { regex::escape(&options.query) };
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

fn collect_candidate_files(
    root: &Path,
    include: &GlobFilter,
    exclude: &GlobFilter,
    respect_gitignore: bool,
    max_file_size_bytes: Option<u64>,
    max_files: Option<usize>,
    cancel: Option<&Arc<AtomicBool>>,
) -> (Vec<PathBuf>, bool) {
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
            move |entry| {
                if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                    !should_skip_dir(entry.path(), &root)
                } else {
                    true
                }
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
        let rel = path.strip_prefix(root).unwrap_or(path);

        if !exclude.is_empty() && exclude.is_excluded(rel) {
            continue;
        }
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
    let exclude = GlobFilter::from_patterns(&options.exclude_globs, false)?;

    let (files, walk_cancelled) = collect_candidate_files(
        root,
        &include,
        &exclude,
        options.respect_gitignore,
        Some(options.max_file_size_bytes),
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

            let mut file = File::open(path).ok()?;
            let mut buf = Vec::new();
            file.read_to_end(&mut buf).ok()?;
            if is_probably_binary(&buf) {
                return None;
            }
            let Ok(text) = std::str::from_utf8(&buf) else {
                return None;
            };

            files_searched.fetch_add(1, Ordering::Relaxed);

            let mut matches_in_file = Vec::new();
            for (line_idx, raw_line) in text.lines().enumerate() {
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
    if !root.is_dir() {
        return Err(WorkspaceError::NotADirectory(root.to_path_buf()));
    }
    let include = GlobFilter::empty();
    let exclude = GlobFilter::from_patterns(exclude_globs, false)?;
    let (mut files, _cancelled) =
        collect_candidate_files(root, &include, &exclude, true, None, Some(max_files), cancel);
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
    if limit == 0 {
        return Vec::new();
    }
    let q = query.trim().to_lowercase();
    let mut matches: Vec<FuzzyFileMatch> = files
        .iter()
        .filter_map(|path| {
            let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
            if q.is_empty() {
                return Some(FuzzyFileMatch { path: path.clone(), relative_path: rel, score: 0 });
            }
            let score = fuzzy_score(&rel, &q)?;
            Some(FuzzyFileMatch { path: path.clone(), relative_path: rel, score })
        })
        .collect();

    matches.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.relative_path.len().cmp(&b.relative_path.len()))
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    matches.truncate(limit);
    matches
}

fn fuzzy_score(candidate: &str, query_lower: &str) -> Option<i64> {
    let cand_lower = candidate.to_lowercase();
    let file_name_start = cand_lower.rfind('/').map_or(0, |i| i + 1);
    let mut score = 0i64;
    let mut search_from = 0usize;
    let mut prev_match_idx: Option<usize> = None;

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
        if prev_match_idx.is_some_and(|p| abs_idx == p + 1) {
            score += 14;
        }

        prev_match_idx = Some(abs_idx);
        search_from = abs_idx + qch.len_utf8();
    }

    // Prefer shorter relative paths slightly on ties.
    score -= (candidate.len() as i64) / 8;
    Some(score)
}

/// Preview workspace-wide search-and-replace line diffs without touching any files on disk.
///
/// When `options.is_regex` is `true`, `replacement` supports standard Rust regex capture groups
/// (e.g. `${1}`). When `false`, `replacement` is treated strictly as literal text (`$...` is
/// never expanded).
pub fn search_workspace_replace_preview(
    root: &Path,
    options: &SearchOptions,
    replacement: &str,
) -> Result<Vec<ReplacePreview>> {
    if !root.is_dir() {
        return Err(WorkspaceError::NotADirectory(root.to_path_buf()));
    }
    if options.query.is_empty() || options.max_results == 0 {
        return Ok(Vec::new());
    }

    let regex = compile_search_regex(options)?;
    let include = GlobFilter::from_patterns(&options.include_globs, false)?;
    let exclude = GlobFilter::from_patterns(&options.exclude_globs, false)?;

    let (files, cancelled) = collect_candidate_files(
        root,
        &include,
        &exclude,
        options.respect_gitignore,
        Some(options.max_file_size_bytes),
        None,
        options.cancel.as_ref(),
    );
    if cancelled {
        return Ok(Vec::new());
    }

    let mut previews = Vec::new();
    let cancel = options.cancel.as_deref();

    for path in files {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            break;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if is_probably_binary(&bytes) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };

        for (line_idx, raw_line) in text.lines().enumerate() {
            let count = regex.find_iter(raw_line).count();
            if count == 0 {
                continue;
            }
            let new_line = if options.is_regex {
                regex.replace_all(raw_line, replacement).into_owned()
            } else {
                regex.replace_all(raw_line, NoExpand(replacement)).into_owned()
            };
            previews.push(ReplacePreview {
                path: path.clone(),
                line: line_idx + 1,
                old_line: raw_line.to_owned(),
                new_line,
                replacement_count: count,
            });
            if previews.len() >= options.max_results {
                return Ok(previews);
            }
        }
    }

    Ok(previews)
}

/// Apply workspace-wide replacements across matching files using locked atomic writes.
///
/// Each modified file is updated via [`read_modify_write_locked`], keeping the coordination
/// [`crate::FileLockGuard`] alive for the entire read -> replace -> atomic temp-rename cycle.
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
    let exclude = GlobFilter::from_patterns(&options.exclude_globs, false)?;

    let (files, cancelled) = collect_candidate_files(
        root,
        &include,
        &exclude,
        options.respect_gitignore,
        Some(options.max_file_size_bytes),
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
        let wrote = read_modify_write_if_some_locked(&path, |bytes| {
            if is_probably_binary(bytes) {
                skipped = true;
                return Ok(None);
            }
            let Ok(text) = std::str::from_utf8(bytes) else {
                skipped = true;
                return Ok(None);
            };
            let matches = regex.find_iter(text).count();
            if matches == 0 {
                return Ok(None);
            }
            count_in_file = matches;
            let updated = if options.is_regex {
                regex.replace_all(text, replacement).into_owned()
            } else {
                regex.replace_all(text, NoExpand(replacement)).into_owned()
            };
            Ok(Some(updated.into_bytes()))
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
/// - [`ExternalChangeStatus::Modified`] / [`ExternalChangeStatus::Deleted`] relative to the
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
    let _exclude = GlobFilter::from_patterns(&options.exclude_globs, false)?;

    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        summary.cancelled = true;
        return Ok(summary);
    }

    for (path, snapshot) in expected {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            summary.cancelled = true;
            break;
        }
        let outcome = match apply_checked_to_file(path, options, &regex, replacement, snapshot) {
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
    Ok(summary)
}

/// Checked single-file replacement cycle. The coordination lock is held for the entire
/// snapshot check, read, and atomic write so no cooperating writer can slip in between.
fn apply_checked_to_file(
    path: &Path,
    options: &SearchOptions,
    regex: &Regex,
    replacement: &str,
    expected: &FileSnapshot,
) -> Result<ReplaceFileOutcome> {
    let lock_path = coordination_lock_path(path);
    let _guard = FileLockGuard::lock_exclusive(&lock_path)?;

    match check_external_modification(path, expected)? {
        ExternalChangeStatus::Unchanged => {}
        ExternalChangeStatus::Modified(fresh) => {
            return Ok(ReplaceFileOutcome::Modified(fresh));
        }
        ExternalChangeStatus::Deleted => return Ok(ReplaceFileOutcome::Deleted),
    }

    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // Never recreate a deleted file, even for empty-matching regexes.
            return Ok(ReplaceFileOutcome::Deleted);
        }
        Err(source) => {
            return Err(WorkspaceError::IoPath { path: path.to_path_buf(), source });
        }
    };

    if is_probably_binary(&bytes) {
        return Ok(ReplaceFileOutcome::Skipped);
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(ReplaceFileOutcome::Skipped);
    };
    let matches = regex.find_iter(text).count();
    if matches == 0 {
        return Ok(ReplaceFileOutcome::NoMatches);
    }
    let updated = if options.is_regex {
        regex.replace_all(text, replacement).into_owned()
    } else {
        regex.replace_all(text, NoExpand(replacement)).into_owned()
    };
    atomic_write_while_locked(path, updated.as_bytes())?;
    Ok(ReplaceFileOutcome::Applied { replacements: matches })
}

/// Atomically replace `path` with `content` while the caller already holds the coordination
/// lock.
///
/// Mirrors the private write cycle in [`crate::lock`]; re-acquiring the lock here (e.g. via
/// [`crate::atomic_write`]) could self-deadlock on platforms with per-handle lock semantics.
fn atomic_write_while_locked(path: &Path, content: &[u8]) -> Result<()> {
    let parent =
        path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));

    std::fs::create_dir_all(parent)
        .map_err(|source| WorkspaceError::IoPath { path: parent.to_path_buf(), source })?;

    let existing_perms = std::fs::metadata(path).ok().map(|m| m.permissions());
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp_path = parent.join(format!(".{file_name}.{}.vsrtmp", Uuid::new_v4()));

    let write_res = (|| -> Result<()> {
        let mut tmp = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|source| WorkspaceError::IoPath { path: tmp_path.clone(), source })?;

        tmp.write_all(content)
            .map_err(|source| WorkspaceError::IoPath { path: tmp_path.clone(), source })?;
        tmp.sync_all()
            .map_err(|source| WorkspaceError::IoPath { path: tmp_path.clone(), source })?;

        if let Some(perms) = existing_perms {
            let _ = tmp.set_permissions(perms);
        }
        drop(tmp);

        std::fs::rename(&tmp_path, path)
            .map_err(|source| WorkspaceError::IoPath { path: path.to_path_buf(), source })?;

        // Best-effort directory fsync for durability on POSIX filesystems.
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();

    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }

    write_res
}
