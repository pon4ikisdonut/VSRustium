//! Explicit, read-only reconstruction of missing diff3 sections. Only attach
//! results if every conflict and every context line matches the editor.
use super::super::source::{Side, Source};
use super::Snapshot;
use crate::git_roots::stash::git;
use anyhow::{ensure, Context, Result};
use std::io::Write;
use std::path::{Component, Path};
use vsr_editor::{normalize_line_endings, LineEnding};
use vsr_workspace::snapshot::regular_metadata;

const MAX_BLOB: usize = 1024 * 1024;
pub(super) const MAX_VIEW: usize = MAX_BLOB * 4;
pub(super) const MAX_LINES: usize = 200_000;
pub(super) const MAX_CONFLICTS: usize = 512;

pub(in crate::merge) fn relative(root: &Path, path: &Path) -> Result<String> {
    ensure!(
        root.is_absolute() && regular_metadata(&root.symlink_metadata()?, true),
        "The repository location changed."
    );
    let mut parts = Vec::new();
    let mut current = root.to_owned();
    for component in path.strip_prefix(root)?.components() {
        let Component::Normal(name) = component else {
            anyhow::bail!("Expected a path inside the worktree.");
        };
        current.push(name);
        ensure!(
            regular_metadata(&current.symlink_metadata()?, current != path),
            "This comparison requires a regular file without links."
        );
        parts.push(name.to_str().context("Expected a UTF-8 path.")?);
    }
    ensure!(!parts.is_empty(), "No working file selected.");
    Ok(parts.join("/"))
}

pub(super) fn stages(bytes: &[u8], name: &str) -> Result<[String; 3]> {
    let mut ids = [String::new(), String::new(), String::new()];
    let bytes = bytes.strip_suffix(&[0]).context("No unmerged Git stages for this file.")?;
    for entry in bytes.split(|&v| v == 0) {
        let (header, path) =
            std::str::from_utf8(entry)?.split_once('\t').context("Invalid Git record.")?;
        let mut fields = header.split(' ');
        let mode = fields.next();
        let oid = fields.next().context("Missing Git object.")?;
        let index = match fields.next() {
            Some("1") => 0,
            Some("2") => 1,
            Some("3") => 2,
            _ => anyhow::bail!("Unknown Git stage."),
        };
        ensure!(
            name == path
                && matches!(mode, Some("100644" | "100755"))
                && git::oid(oid)
                && fields.next().is_none()
                && ids[index].is_empty(),
            "Expected one regular path with distinct Git stages."
        );
        ids[index] = oid.to_owned();
    }
    ensure!(
        ids.iter().all(|id| !id.is_empty() && id.len() == ids[0].len()),
        "Git must have a Base, Current and Incoming for this path."
    );
    Ok(ids)
}

async fn blob(root: &Path, id: &str) -> Result<Vec<u8>> {
    let size = git::read(root, &["cat-file", "-s", id]).await?;
    let size: usize = std::str::from_utf8(&size)?.trim().parse()?;
    ensure!(size <= MAX_BLOB, "Each Git stage must fit in 1 MiB.");
    let raw = git::read(root, &["cat-file", "blob", id]).await?;
    ensure!(
        raw.len() == size && !raw.contains(&0) && std::str::from_utf8(&raw).is_ok(),
        "Expected three UTF-8 text files."
    );
    ensure!(
        raw.iter().filter(|&&b| b == b'\n').count() <= MAX_LINES / 3,
        "Too many lines to compare."
    );
    Ok(raw)
}

pub(super) fn extract(text: &str, merged: &str, oid: &str) -> Result<Snapshot> {
    const MISMATCH: &str =
        "The index did not reproduce the entire conflict. The editor was left unchanged.";
    ensure!(
        text.len() <= MAX_VIEW
            && merged.len() <= MAX_VIEW
            && text.lines().take(MAX_LINES + 1).count() <= MAX_LINES
            && merged.lines().take(MAX_LINES + 1).count() <= MAX_LINES,
        "The comparison exceeds the merge preview limit."
    );
    // Ignore a platform line ending conversion. A lone CR is ambiguous.
    let a = text.replace("\r\n", "\n");
    let b = merged.replace("\r\n", "\n");
    ensure!(!a.contains('\r') && !b.contains('\r') && !b.contains('\0'), MISMATCH);
    let mut actual_lines = text.split_inclusive('\n').enumerate();
    let doc = Source::new(a);
    let comparison = Source::new(b);
    ensure!(
        doc.problem.is_none()
            && comparison.problem.is_none()
            && doc.marker_size == comparison.marker_size
            && !doc.hunks.is_empty()
            && doc.hunks.len() <= MAX_CONFLICTS
            && doc.hunks.len() == comparison.hunks.len()
            && doc.text.starts_with('\u{feff}') == comparison.text.starts_with('\u{feff}'),
        MISMATCH
    );
    let mut values = Vec::with_capacity(doc.hunks.len());
    let (mut left, mut right) = (0, 0);
    for (a, b) in doc.hunks.iter().zip(&comparison.hunks) {
        ensure!(
            a.base.is_none()
                && b.base.is_some()
                && doc.slice(left..a.head) == comparison.slice(right..b.head)
                && [Side::Current, Side::Incoming]
                    .into_iter()
                    .all(|s| doc.slice(a.lines(s)) == comparison.slice(b.lines(s))),
            MISMATCH
        );
        let base = comparison.slice(b.lines(Side::Base));
        ensure!(base.is_empty() || base.ends_with('\n'), MISMATCH);
        let (_, marker) = actual_lines.find(|(row, _)| *row == a.head).context(MISMATCH)?;
        let eol = if marker.ends_with("\r\n") { LineEnding::Crlf } else { LineEnding::Lf };
        values.push(normalize_line_endings(base, eol));
        left = a.tail + 1;
        right = b.tail + 1;
    }
    ensure!(
        doc.slice(left..doc.rows.len()) == comparison.slice(right..comparison.rows.len()),
        MISMATCH
    );
    Ok(Snapshot { oid: oid.to_owned(), values })
}

pub(super) async fn load(
    root: &Path,
    path: &Path,
    text: &str,
    marker_size: usize,
) -> Result<Snapshot> {
    let name = relative(root, path)?;
    let args = ["ls-files", "--unmerged", "-z", "--", name.as_str()];
    let original = git::read(root, &args).await?;
    let [base, current, incoming] = stages(&original, &name)?;
    // --object-id requires a newer Git than Debian 12 ships. Use private
    // input copies instead. --stdout never rewrites any of these files.
    let mut builder = tempfile::Builder::new();
    builder.prefix("vsr-merge-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir()?;
    let files = ["current", "base", "incoming"].map(|name| dir.path().join(name));
    for (file, id) in files.iter().zip([&current, &base, &incoming]) {
        let bytes = blob(root, id).await?;
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(file)?.write_all(&bytes)?;
    }
    let names =
        files.each_ref().map(|p| p.to_str().context("Expected a UTF-8 temporary directory."));
    let [current_path, base_path, incoming_path] = names;
    let merged =
        git::merge_view(root, [current_path?, base_path?, incoming_path?], marker_size).await?;
    dir.close()?;
    let result = extract(text, std::str::from_utf8(&merged)?, &base)?;
    ensure!(
        relative(root, path)? == name && git::read(root, &args).await? == original,
        "Git stages changed during the comparison. Try again."
    );
    Ok(result)
}
