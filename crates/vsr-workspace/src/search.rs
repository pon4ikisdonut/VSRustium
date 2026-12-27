use crate::error::{Result, WorkspaceError};
use crate::glob::GlobFilter;
use ignore::WalkBuilder;
use rayon::prelude::*;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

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
    /// Valid UTF-8 byte ranges `(start, end)` within `line_text` identifying each match.
    pub match_ranges: Vec<(usize, usize)>,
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

fn truncate_utf8_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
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

                let mut ranges = Vec::new();
                for m in regex.find_iter(raw_line) {
                    ranges.push((m.start(), m.end()));
                }
                if ranges.is_empty() {
                    continue;
                }

                let prev = found_count.fetch_add(1, Ordering::Relaxed);
                if prev >= max_results {
                    truncated.store(true, Ordering::Relaxed);
                    break;
                }

                let first_start = ranges[0].0;
                let column = raw_line[..first_start].chars().count() + 1;
                let preview = truncate_utf8_boundary(raw_line, MAX_LINE_PREVIEW_BYTES);
                let safe_ranges: Vec<(usize, usize)> = ranges
                    .into_iter()
                    .filter(|(s, e)| {
                        *s <= preview.len()
                            && *e <= preview.len()
                            && preview.is_char_boundary(*s)
                            && preview.is_char_boundary(*e)
                    })
                    .collect();

                matches_in_file.push(SearchResult {
                    path: path.clone(),
                    line: line_idx + 1,
                    column,
                    line_text: preview.to_owned(),
                    match_ranges: safe_ranges,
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
