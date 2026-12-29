//! Only direct local refs and ordinary blobs. Never invoke diff drivers,
//! textconv, checkout filters or any command supplied by the workspace.
use super::super::diff;
use crate::git_roots::stash::git::{self, Worktree};
use anyhow::{ensure, Context, Result};
use std::path::Path;
use std::sync::Arc;
use vsr_editor::{EncodingInfo, TextBuffer};

const MAX_BRANCHES: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Branch {
    pub name: String,
    pub oid: String,
}

pub(in crate::compare_saved) struct Choice {
    pub(super) tree: Arc<Worktree>,
    pub(super) branch: Branch,
}

pub(super) struct Inventory {
    pub tree: Arc<Worktree>,
    pub branches: Vec<Branch>,
}

fn parse(bytes: &[u8]) -> Result<Vec<Branch>> {
    let mut branches = Vec::new();
    for (i, line) in
        std::str::from_utf8(bytes).context("Expected UTF-8 branch names.")?.lines().enumerate()
    {
        ensure!(i < MAX_BRANCHES, "Comparison supports up to {MAX_BRANCHES} local branches.");
        let mut fields = line.split('\0');
        let name = fields
            .next()
            .and_then(|s| s.strip_prefix("refs/heads/"))
            .context("Expected a local branch.")?;
        let oid = fields.next().context("Missing branch commit.")?;
        let sym = fields.next().context("Missing ref type.")?;
        ensure!(fields.next().is_none() && git::oid(oid), "Malformed local ref.");
        if !sym.is_empty()
            || name.is_empty()
            || name.len() > 512
            || name.contains(['\u{fffd}', '\u{200b}', '\u{feff}'])
            || git::visible(name, 512) != name
        {
            continue;
        }
        branches.push(Branch { name: name.into(), oid: oid.into() });
    }
    ensure!(!branches.is_empty(), "No supported local branches found.");
    Ok(branches)
}

pub(super) async fn list(root: &Path) -> Result<Inventory> {
    let tree = Worktree::read(root).await?;
    let count = format!("--count={}", MAX_BRANCHES + 1);
    let bytes = git::read(
        root,
        &[
            "for-each-ref",
            &count,
            "--sort=refname",
            "--format=%(refname)%00%(objectname)%00%(symref)",
            "refs/heads/",
        ],
    )
    .await?;
    tree.check_identity()?;
    Ok(Inventory { tree: Arc::new(tree), branches: parse(&bytes)? })
}

fn blob<'a>(bytes: &'a [u8], name: &str) -> Result<(&'a str, usize)> {
    ensure!(!bytes.is_empty(), "This path does not exist in the selected commit.");
    let record =
        std::str::from_utf8(bytes)?.strip_suffix('\0').context("Incomplete tree record.")?;
    let (meta, path) = record.split_once('\t').context("Missing Git path.")?;
    ensure!(path == name, "Expected exactly one matching Git path.");
    let mut fields = meta.split_ascii_whitespace();
    ensure!(
        matches!(fields.next(), Some("100644" | "100755")) && fields.next() == Some("blob"),
        "Only regular files can be compared."
    );
    let oid = fields.next().context("Missing blob ID.")?;
    let size: usize = fields.next().context("Missing blob size.")?.parse()?;
    ensure!(git::oid(oid) && fields.next().is_none(), "Malformed blob metadata.");
    ensure!(size <= diff::MAX_BYTES, "Comparison supports up to 1 MiB per side.");
    Ok((oid, size))
}

pub(super) async fn compare_commit(
    tree: &Worktree,
    commit: &str,
    name: &str,
    buffer: TextBuffer,
    encoding: EncodingInfo,
) -> Result<diff::Diff> {
    tree.check_identity()?;
    let root = &tree.root;
    ensure!(git::oid(commit) && commit.len() == tree.head.len(), "Expected a full commit ID.");
    let kind = git::read(root, &["cat-file", "-t", commit]).await?;
    ensure!(kind == b"commit\n" || kind == b"commit\r\n", "Expected a Git commit.");
    let entry =
        git::read(root, &["ls-tree", "-z", "-l", "--full-tree", commit, "--", name]).await?;
    let (oid, expected) = blob(&entry, name)?;
    let bytes = git::read(root, &["cat-file", "blob", oid]).await?;
    ensure!(bytes.len() == expected, "Unexpected Git blob size.");
    tokio::task::spawn_blocking(move || diff::compare(&bytes, buffer, encoding, false)).await?
}

pub(super) async fn compare(
    choice: Choice,
    name: String,
    buffer: TextBuffer,
    encoding: EncodingInfo,
) -> Result<diff::Diff> {
    let tree = &choice.tree;
    let diff = compare_commit(tree, &choice.branch.oid, &name, buffer, encoding).await?;
    // Resolve the ref again only to reject a race. Never replace the reviewed
    // OID with a newer commit or try the same path in a different repository.
    let current = list(&tree.root).await?;
    ensure!(
        current.tree == *tree && current.branches.contains(&choice.branch),
        "Repository or branch changed. Choose a branch again."
    );
    Ok(diff)
}

#[test]
fn branch_compare_checks_record_boundaries_and_regular_modes() -> Result<()> {
    let oid = "a".repeat(64);
    let record = format!("refs/heads/test\0{oid}\0\n");
    let refs = format!(
        "{record}refs/heads/alias\0{oid}\0refs/heads/test\nrefs/heads/spoof\u{202e}\0{oid}\0\n"
    );
    assert_eq!(parse(refs.as_bytes())?, [Branch { name: "test".into(), oid: oid.clone() }]);
    assert!(parse(record.repeat(MAX_BRANCHES + 1).as_bytes()).is_err());
    assert!(parse(b"refs/heads/main\0abcd\0\n").is_err());
    let entry = format!("100755 blob {oid}    9\tfile\0");
    assert_eq!(blob(entry.as_bytes(), "file")?, (oid.as_str(), 9));
    assert!(blob(entry.as_bytes(), "other").is_err());
    assert!(blob(entry.repeat(2).as_bytes(), "file").is_err());
    assert!(blob(entry.replace("100755", "120000").as_bytes(), "file").is_err());
    Ok(())
}
