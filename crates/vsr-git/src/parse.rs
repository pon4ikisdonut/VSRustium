use crate::error::{GitError, Result};
use crate::types::{
    BlameLine, BranchInfo, CommitInfo, DiffHunk, DiffLine, DiffLineKind, FileDiff, GitFileChange,
    GitFileState, GitStatus, GutterMark, GutterMarkKind,
};
use std::collections::HashMap;

/// Parse output of `git status --porcelain=v2 -b -z`.
///
/// Using `-z` ensures filenames with spaces, quotes, control characters, or Unicode are never
/// C-quoted or truncated. Non-UTF-8 byte sequences are decoded lossily so status never crashes.
pub fn parse_status_porcelain_v2_z(bytes: &[u8]) -> Result<GitStatus> {
    let mut status = GitStatus::default();
    let records: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
    let mut i = 0;

    while i < records.len() {
        let record = records[i];
        i += 1;
        if record.is_empty() {
            continue;
        }

        let line = String::from_utf8_lossy(record);
        if let Some(header) = line.strip_prefix("# ") {
            parse_branch_header(header, &mut status);
            continue;
        }

        let first_byte = record[0];
        match first_byte {
            b'1' => {
                // 1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>
                let (xy, path) = parse_porcelain_v2_fields(&line, 8)?;
                let mut chars = xy.chars();
                let x = chars.next().unwrap_or('.');
                let y = chars.next().unwrap_or('.');
                if x != '.' {
                    status.staged.push(GitFileChange {
                        path: path.to_owned(),
                        orig_path: None,
                        state: map_xy_char(x),
                    });
                }
                if y != '.' {
                    status.unstaged.push(GitFileChange {
                        path: path.to_owned(),
                        orig_path: None,
                        state: map_xy_char(y),
                    });
                }
            }
            b'2' => {
                // 2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>\0<origPath>
                let (xy, path) = parse_porcelain_v2_fields(&line, 9)?;
                let orig_path = if i < records.len() && !records[i].is_empty() {
                    let orig = String::from_utf8_lossy(records[i]).into_owned();
                    i += 1;
                    Some(orig)
                } else {
                    if i < records.len() {
                        i += 1;
                    }
                    None
                };
                let mut chars = xy.chars();
                let x = chars.next().unwrap_or('.');
                let y = chars.next().unwrap_or('.');
                if x != '.' {
                    status.staged.push(GitFileChange {
                        path: path.to_owned(),
                        orig_path: orig_path.clone(),
                        state: map_xy_char(x),
                    });
                }
                if y != '.' {
                    status.unstaged.push(GitFileChange {
                        path: path.to_owned(),
                        orig_path,
                        state: map_xy_char(y),
                    });
                }
            }
            b'u' => {
                // u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>
                let (_xy, path) = parse_porcelain_v2_fields(&line, 10)?;
                status.conflicted.push(GitFileChange {
                    path: path.to_owned(),
                    orig_path: None,
                    state: GitFileState::Conflicted,
                });
            }
            b'?' => {
                if let Some(path) = line.strip_prefix("? ") {
                    status.untracked.push(GitFileChange {
                        path: path.to_owned(),
                        orig_path: None,
                        state: GitFileState::Untracked,
                    });
                }
            }
            b'!' => {
                // Ignored files are intentionally skipped by default status views.
            }
            _ => {
                // Unknown porcelain record type; ignore gracefully for forward compatibility.
            }
        }
    }

    Ok(status)
}

fn parse_branch_header(header: &str, status: &mut GitStatus) {
    if let Some(oid) = header.strip_prefix("branch.oid ") {
        if oid != "(initial)" {
            status.head_oid = Some(oid.to_owned());
        }
    } else if let Some(head) = header.strip_prefix("branch.head ") {
        if head != "(detached)" {
            status.branch = Some(head.to_owned());
        }
    } else if let Some(upstream) = header.strip_prefix("branch.upstream ") {
        status.upstream = Some(upstream.to_owned());
    } else if let Some(ab) = header.strip_prefix("branch.ab ") {
        for token in ab.split_whitespace() {
            if let Some(ahead_str) = token.strip_prefix('+') {
                if let Ok(ahead) = ahead_str.parse::<u32>() {
                    status.ahead = ahead;
                }
            } else if let Some(behind_str) = token.strip_prefix('-') {
                if let Ok(behind) = behind_str.parse::<u32>() {
                    status.behind = behind;
                }
            }
        }
    }
}

/// Extract the `XY` field (token index 1) and the remainder path after `fields_before_path` spaces.
fn parse_porcelain_v2_fields(line: &str, fields_before_path: usize) -> Result<(&str, &str)> {
    let mut space_count = 0usize;
    let mut xy_start = None;
    let mut xy_end = None;
    let mut path_start = None;

    for (idx, ch) in line.char_indices() {
        if ch == ' ' {
            space_count += 1;
            if space_count == 1 {
                xy_start = Some(idx + 1);
            } else if space_count == 2 {
                xy_end = Some(idx);
            }
            if space_count == fields_before_path {
                path_start = Some(idx + 1);
                break;
            }
        }
    }

    match (xy_start, xy_end, path_start) {
        (Some(xs), Some(xe), Some(ps)) if xs <= xe && ps <= line.len() => {
            Ok((&line[xs..xe], &line[ps..]))
        }
        _ => Err(GitError::InvalidOutput(format!("malformed porcelain v2 record: {line}"))),
    }
}

fn map_xy_char(c: char) -> GitFileState {
    match c {
        'M' => GitFileState::Modified,
        'A' => GitFileState::Added,
        'D' => GitFileState::Deleted,
        'R' => GitFileState::Renamed,
        'C' => GitFileState::Copied,
        'T' => GitFileState::TypeChanged,
        'U' => GitFileState::Conflicted,
        '?' => GitFileState::Untracked,
        '!' => GitFileState::Ignored,
        _ => GitFileState::Modified,
    }
}

/// Parse a unified diff hunk header such as `@@ -10,5 +12,7 @@ fn foo()`.
pub fn parse_hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    let rest = line.strip_prefix("@@ -")?;
    let end_idx = rest.find(" @@")?;
    let ranges = &rest[..end_idx];
    let (old_part, new_part) = ranges.split_once(" +")?;
    let (old_start, old_count) = parse_range_pair(old_part)?;
    let (new_start, new_count) = parse_range_pair(new_part)?;
    Some((old_start, old_count, new_start, new_count))
}

fn parse_range_pair(s: &str) -> Option<(usize, usize)> {
    if let Some((start_s, count_s)) = s.split_once(',') {
        Some((start_s.parse().ok()?, count_s.parse().ok()?))
    } else {
        Some((s.parse().ok()?, 1))
    }
}

/// Parse unified diff text into structured `FileDiff` hunks and lines.
pub fn parse_unified_diff(raw: &str, path: &str, staged: bool) -> FileDiff {
    let mut hunks = Vec::new();
    let mut current: Option<DiffHunk> = None;
    let mut old_line = 0usize;
    let mut new_line = 0usize;

    for line in raw.lines() {
        if line.starts_with("diff --git ") {
            if let Some(hunk) = current.take() {
                hunks.push(hunk);
            }
            continue;
        }
        if line.starts_with("@@ ") {
            if let Some(hunk) = current.take() {
                hunks.push(hunk);
            }
            if let Some((os, oc, ns, nc)) = parse_hunk_header(line) {
                old_line = os;
                new_line = ns;
                current = Some(DiffHunk {
                    header: line.to_owned(),
                    old_start: os,
                    old_count: oc,
                    new_start: ns,
                    new_count: nc,
                    lines: Vec::new(),
                });
            }
            continue;
        }

        let Some(hunk) = current.as_mut() else {
            continue;
        };

        if let Some(content) = line.strip_prefix('+') {
            hunk.lines.push(DiffLine {
                kind: DiffLineKind::Added,
                old_line: None,
                new_line: Some(new_line),
                content: content.to_owned(),
            });
            new_line = new_line.saturating_add(1);
        } else if let Some(content) = line.strip_prefix('-') {
            hunk.lines.push(DiffLine {
                kind: DiffLineKind::Deleted,
                old_line: Some(old_line),
                new_line: None,
                content: content.to_owned(),
            });
            old_line = old_line.saturating_add(1);
        } else if let Some(content) = line.strip_prefix(' ') {
            hunk.lines.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(old_line),
                new_line: Some(new_line),
                content: content.to_owned(),
            });
            old_line = old_line.saturating_add(1);
            new_line = new_line.saturating_add(1);
        }
        // Lines like "\ No newline at end of file" are ignored cleanly.
    }

    if let Some(hunk) = current {
        hunks.push(hunk);
    }

    FileDiff { path: path.to_owned(), staged, raw: raw.to_owned(), hunks }
}

/// Compute VS Code-style editor gutter bars from unified diff output (`git diff -U0` recommended).
///
/// Returned ranges use 1-based inclusive line numbers in the working copy.
/// - Pure additions (`old_count == 0, new_count > 0`) produce [`GutterMarkKind::Added`].
/// - Pure deletions (`old_count > 0, new_count == 0`) produce [`GutterMarkKind::Deleted`].
/// - Replacements (`old_count > 0, new_count > 0`) produce [`GutterMarkKind::Modified`].
pub fn compute_gutter_marks(diff_raw: &str) -> Vec<GutterMark> {
    let mut marks = Vec::new();

    for line in diff_raw.lines() {
        let Some((_old_start, old_count, new_start, new_count)) = parse_hunk_header(line) else {
            continue;
        };

        if old_count == 0 && new_count > 0 {
            let start = new_start.max(1);
            marks.push(GutterMark {
                start_line: start,
                end_line: start + new_count - 1,
                kind: GutterMarkKind::Added,
            });
        } else if old_count > 0 && new_count == 0 {
            let anchor = new_start.max(1);
            marks.push(GutterMark {
                start_line: anchor,
                end_line: anchor,
                kind: GutterMarkKind::Deleted,
            });
        } else if old_count > 0 && new_count > 0 {
            let start = new_start.max(1);
            marks.push(GutterMark {
                start_line: start,
                end_line: start + new_count - 1,
                kind: GutterMarkKind::Modified,
            });
        }
    }

    marks
}

/// Parse `git log` output formatted with `--format=%H%x1f%h%x1f%an%x1f%ae%x1f%at%x1f%s%x1e`.
pub fn parse_log_output(bytes: &[u8]) -> Vec<CommitInfo> {
    let text = String::from_utf8_lossy(bytes);
    let mut commits = Vec::new();

    for record in text.split('\x1e') {
        let trimmed = record.trim_matches(|c| c == '\n' || c == '\r');
        if trimmed.is_empty() {
            continue;
        }
        let mut fields = trimmed.split('\x1f');
        let (
            Some(hash),
            Some(short_hash),
            Some(author_name),
            Some(author_email),
            Some(ts_str),
            Some(subject),
        ) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        )
        else {
            continue;
        };

        let timestamp = ts_str.trim().parse::<i64>().unwrap_or(0);
        commits.push(CommitInfo {
            hash: hash.to_owned(),
            short_hash: short_hash.to_owned(),
            author_name: author_name.to_owned(),
            author_email: author_email.to_owned(),
            timestamp,
            subject: subject.to_owned(),
        });
    }

    commits
}

/// Parse `git for-each-ref` output formatted with:
/// `%(refname)%x1f%(refname:short)%x1f%(HEAD)%x1f%(upstream:short)%x1f%(upstream:track)%x1f%(objectname:short)`
pub fn parse_branches_output(bytes: &[u8]) -> Vec<BranchInfo> {
    let mut branches = Vec::new();

    // Never let replacement characters redirect a selection to another ref.
    for line in bytes.split(|b| *b == b'\n').filter_map(|line| std::str::from_utf8(line).ok()) {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split('\x1f');
        let (Some(refname), Some(short), Some(head), Some(upstream), Some(track), Some(oid)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };

        // Skip symbolic HEAD pointer like refs/remotes/origin/HEAD
        if refname.ends_with("/HEAD") || fields.next().is_some_and(|sym| !sym.is_empty()) {
            continue;
        }

        // Git's %(refname:short) may add "remotes/" to disambiguate a tag.
        let remote = refname.strip_prefix("refs/remotes/");
        let is_remote = remote.is_some();
        let is_current = head.trim() == "*";
        let (ahead, behind) = parse_track_counts(track);

        branches.push(BranchInfo {
            name: remote.unwrap_or(short).to_owned(),
            is_current,
            is_remote,
            upstream: (!upstream.is_empty()).then(|| upstream.to_owned()),
            ahead,
            behind,
            last_commit_hash: (!oid.is_empty()).then(|| oid.to_owned()),
        });
    }

    branches
}

fn parse_track_counts(track: &str) -> (u32, u32) {
    let mut ahead = 0u32;
    let mut behind = 0u32;
    let inner = track.trim().trim_start_matches('[').trim_end_matches(']');

    for part in inner.split(',') {
        let p = part.trim();
        if let Some(n) = p.strip_prefix("ahead ") {
            if let Ok(v) = n.trim().parse::<u32>() {
                ahead = v;
            }
        } else if let Some(n) = p.strip_prefix("behind ") {
            if let Ok(v) = n.trim().parse::<u32>() {
                behind = v;
            }
        }
    }

    (ahead, behind)
}

#[derive(Debug, Clone, Default)]
struct BlameCommitMeta {
    author: String,
    summary: String,
    timestamp: i64,
}

/// Parse output of `git blame --porcelain`.
///
/// Porcelain blame emits full commit metadata (`author`, `author-time`, `summary`) only the first
/// time each commit SHA appears; subsequent entries referencing the same SHA reuse cached metadata.
pub fn parse_blame_porcelain(bytes: &[u8]) -> Vec<BlameLine> {
    let text = String::from_utf8_lossy(bytes);
    let mut meta_cache: HashMap<String, BlameCommitMeta> = HashMap::new();
    let mut result = Vec::new();

    let mut current_hash: Option<String> = None;
    let mut current_final_line: usize = 0;

    for line in text.lines() {
        // Content line starts with a tab and terminates the current blame entry.
        if line.starts_with('\t') {
            if let Some(hash) = current_hash.take() {
                let meta = meta_cache.get(&hash).cloned().unwrap_or_default();
                let commit_short: String = hash.chars().take(7).collect();
                let author = if meta.author.is_empty() && hash.bytes().all(|b| b == b'0') {
                    "Not Committed Yet".to_owned()
                } else {
                    meta.author
                };
                result.push(BlameLine {
                    line: current_final_line,
                    commit_short,
                    author,
                    summary: meta.summary,
                    timestamp: meta.timestamp,
                });
            }
            continue;
        }

        if current_hash.is_none() {
            // Entry header: <40-hex-oid> <orig-line> <final-line> [<num-lines>]
            let mut parts = line.split_whitespace();
            if let (Some(hash), Some(_orig), Some(final_str)) =
                (parts.next(), parts.next(), parts.next())
            {
                if hash.len() >= 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                    if let Ok(final_line) = final_str.parse::<usize>() {
                        current_hash = Some(hash.to_owned());
                        current_final_line = final_line;
                        meta_cache.entry(hash.to_owned()).or_default();
                    }
                }
            }
            continue;
        }

        let Some(ref hash) = current_hash else {
            continue;
        };
        let meta = meta_cache.entry(hash.clone()).or_default();
        if let Some(author) = line.strip_prefix("author ") {
            meta.author = author.to_owned();
        } else if let Some(ts_str) = line.strip_prefix("author-time ") {
            if let Ok(ts) = ts_str.trim().parse::<i64>() {
                meta.timestamp = ts;
            }
        } else if let Some(summary) = line.strip_prefix("summary ") {
            meta.summary = summary.to_owned();
        }
    }

    result
}
