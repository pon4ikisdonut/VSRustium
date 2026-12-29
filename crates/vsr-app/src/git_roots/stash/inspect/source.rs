//! Read only the saved objects. A path is display metadata here, never a
//! worktree argument or a destination to open, including for untracked files.
use super::super::{
    git::{self, Inventory},
    plan::{modes, records, relative, MAX_FILES},
};
use crate::compare_saved::Snapshots;
use anyhow::{ensure, Context, Result};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Blob {
    oid: String,
    executable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Delta {
    before: Option<Blob>,
    after: Option<Blob>,
}

#[derive(Clone)]
pub(super) struct File {
    pub name: String,
    pub version: &'static str,
    delta: Delta,
}

pub(super) struct Files {
    pub base: String,
    pub rows: Vec<File>,
}

fn valid(book: &Inventory, oid: &str) -> bool {
    git::oid(oid) && oid.len() == book.head.len()
}

async fn object(book: &Inventory, oid: &str, expected: &str) -> Result<()> {
    ensure!(valid(book, oid), "Expected a full stash object ID.");
    let kind = git::read(&book.root, &["cat-file", "-t", oid]).await?;
    ensure!(std::str::from_utf8(&kind)?.trim() == expected, "Expected a Git {expected}.");
    Ok(())
}

// Use the original commit header, not a moving stash number or a simplified
// revision walk. A standard stash has base, index and optional untracked parents.
async fn parents(book: &Inventory, oid: &str) -> Result<Vec<String>> {
    object(book, oid, "commit").await?;
    let bytes = git::read(&book.root, &["cat-file", "commit", oid]).await?;
    let mut lines = bytes.split(|&b| b == b'\n');
    let tree = lines.next().and_then(|l| l.strip_prefix(b"tree ")).context("Missing tree.")?;
    ensure!(valid(book, std::str::from_utf8(tree)?), "Invalid tree.");
    let mut result = Vec::new();
    for line in lines {
        let Some(id) = line.strip_prefix(b"parent ") else { break };
        let id = std::str::from_utf8(id)?;
        ensure!(result.len() < 3 && valid(book, id), "Invalid stash parent.");
        result.push(id.to_owned());
    }
    Ok(result)
}

fn blob(book: &Inventory, mode: &str, oid: &str) -> Result<Option<Blob>> {
    modes(std::iter::once(mode))?;
    ensure!(
        valid(book, oid) && (mode == "000000") == oid.bytes().all(|b| b == b'0'),
        "Malformed stash blob."
    );
    Ok((mode != "000000").then(|| Blob { oid: oid.to_owned(), executable: mode == "100755" }))
}

async fn changes(book: &Inventory, base: &str, commit: &str) -> Result<BTreeMap<String, Delta>> {
    let raw = git::read(
        &book.root,
        &[
            "diff-tree",
            "-r",
            "--raw",
            "--no-commit-id",
            "--no-abbrev",
            "-z",
            "--no-color",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            base,
            commit,
            "--",
        ],
    )
    .await?;
    let mut rows = records(&raw)?;
    let mut result = BTreeMap::new();
    while let Some(header) = rows.next() {
        let parts = header
            .strip_prefix(':')
            .context("Missing tree change.")?
            .split_ascii_whitespace()
            .collect::<Vec<_>>();
        ensure!(parts.len() == 5, "Invalid tree change.");
        let before = blob(book, parts[0], parts[2])?;
        let after = blob(book, parts[1], parts[3])?;
        ensure!(
            matches!(
                (before.is_some(), after.is_some(), parts[4]),
                (true, true, "M") | (false, true, "A") | (true, false, "D")
            ),
            "Unsupported tree change."
        );
        let name = relative(rows.next().context("Missing stash path.")?)?;
        ensure!(
            result.insert(name.to_owned(), Delta { before, after }).is_none(),
            "Duplicate stash path."
        );
        ensure!(result.len() <= MAX_FILES, "Too many saved files.");
    }
    Ok(result)
}

pub(super) async fn files(book: &Inventory, index: usize) -> Result<Files> {
    let oid = &book.entries.get(index).context("Choose an existing stash.")?.oid;
    let ids = parents(book, oid).await?;
    ensure!(
        matches!(ids.len(), 2 | 3) && parents(book, &ids[1]).await? == ids[..1],
        "Expected a complete stash with a saved index."
    );
    let base = &ids[0];
    object(book, base, "commit").await?;
    let work = changes(book, base, oid).await?;
    let mut staged = changes(book, base, &ids[1]).await?;
    let mut rows = Vec::new();
    for (name, delta) in work {
        let version = if staged.get(&name) == Some(&delta) {
            staged.remove(&name);
            "Worktree + index"
        } else {
            "Worktree"
        };
        rows.push(File { name, version, delta });
    }
    for (name, delta) in staged {
        rows.push(File { name, version: "Index", delta });
    }
    if let Some(tree) = ids.get(2) {
        ensure!(parents(book, tree).await?.is_empty(), "Expected an untracked snapshot.");
        let output = git::read(&book.root, &["ls-tree", "-rz", tree, "--"]).await?;
        for row in records(&output)? {
            let (meta, name) = row.split_once('\t').context("Missing untracked path.")?;
            let (mode, id) = meta.split_once(" blob ").context("Expected an untracked blob.")?;
            let after = blob(book, mode, id)?.context("Missing untracked blob.")?;
            rows.push(File {
                name: relative(name)?.to_owned(),
                version: "Untracked",
                delta: Delta { before: None, after: Some(after) },
            });
            ensure!(rows.len() <= MAX_FILES, "Too many saved versions.");
        }
    }
    ensure!(rows.len() <= MAX_FILES, "View supports up to {MAX_FILES} saved versions.");
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    for pair in rows.windows(2) {
        if pair[0].name == pair[1].name {
            ensure!(
                pair[0].version == "Worktree"
                    && pair[1].version == "Index"
                    && pair[0].delta.before == pair[1].delta.before,
                "Ambiguous stash path."
            );
        }
    }
    Ok(Files { base: base.clone(), rows })
}

async fn contents(book: &Inventory, blob: &Option<Blob>) -> Result<Vec<u8>> {
    let Some(blob) = blob else { return Ok(Vec::new()) };
    let oid = &blob.oid;
    object(book, oid, "blob").await?;
    let size = git::read(&book.root, &["cat-file", "-s", oid]).await?;
    let size: usize = std::str::from_utf8(&size)?.trim().parse()?;
    ensure!(size <= Snapshots::MAX_BYTES, "Comparison supports up to 1 MiB per side.");
    let bytes = git::read(&book.root, &["cat-file", "blob", oid]).await?;
    ensure!(bytes.len() == size, "Unexpected Git blob size.");
    Ok(bytes)
}

impl File {
    pub fn status(&self) -> &'static str {
        match (&self.delta.before, &self.delta.after) {
            (None, _) => "Added",
            (_, None) => "Deleted",
            (Some(a), Some(b)) if a.executable != b.executable => {
                if b.executable {
                    "Made executable"
                } else {
                    "Removed executable bit"
                }
            }
            _ => "Modified",
        }
    }

    pub async fn compare(&self, book: &Inventory) -> Result<Snapshots> {
        let before = contents(book, &self.delta.before).await?;
        let after = contents(book, &self.delta.after).await?;
        tokio::task::spawn_blocking(move || Snapshots::new(&before, &after)).await?
    }
}
