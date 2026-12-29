//! Never base a write on the cached branch list or on an abbreviated OID.
use super::super::stash::git::{self, Worktree};
use anyhow::{ensure, Context as _, Result};
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub name: String,
    pub source: Option<String>,
    pub tree: Worktree,
    pub tracking: Option<super::tracking::Tracking>,
}

pub(super) fn literal(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name != "@"
        && !name.contains("@{")
        && !name.contains(char::is_whitespace)
        && !name.contains(['\u{200b}', '\u{feff}'])
        && git::visible(name, 255) == name
        && !git::oid(name)
        && !name.eq_ignore_ascii_case("HEAD")
        && !name.to_ascii_uppercase().ends_with("_HEAD")
        && !name.split('/').next().is_some_and(|s| {
            ["refs", "heads", "tags", "remotes"].iter().any(|r| s.eq_ignore_ascii_case(r))
        })
}

async fn validate_name(root: &Path, name: &str) -> Result<()> {
    ensure!(literal(name), "Enter a literal, unqualified Git branch name without whitespace.");
    let checked = git::read(root, &["check-ref-format", "--branch", name])
        .await
        .context("Invalid Git branch name.")?;
    ensure!(std::str::from_utf8(&checked)?.trim_end() == name, "Git expanded this branch name.");
    let refs = git::read(root, &["for-each-ref", "--format=%(refname)"]).await?;
    let target = name.to_lowercase();
    for line in std::str::from_utf8(&refs).context("Unsupported non-UTF-8 Git reference.")?.lines()
    {
        let reference = line.strip_prefix("refs/").context("Unexpected Git reference.")?;
        let short = reference
            .strip_prefix("heads/")
            .or_else(|| reference.strip_prefix("tags/"))
            .or_else(|| reference.strip_prefix("remotes/"))
            .unwrap_or(reference);
        ensure!(
            short.to_lowercase() != target && reference.to_lowercase() != target,
            "A branch or reference with that name already exists."
        );
    }
    if name.len() >= 4 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
        let arg = format!("--disambiguate={name}");
        ensure!(
            git::read(root, &["rev-parse", &arg]).await?.is_empty(),
            "This name matches an existing object ID."
        );
    }
    Ok(())
}

pub(super) async fn source(root: &Path) -> Result<Option<String>> {
    let bytes = git::read(root, &["rev-parse", "--symbolic-full-name", "HEAD"]).await?;
    let mut lines = std::str::from_utf8(&bytes)?.lines();
    let value = lines.next().context("Missing or ambiguous Git HEAD.")?;
    ensure!(lines.next().is_none(), "Ambiguous Git HEAD.");
    if value == "HEAD" {
        return Ok(None);
    }
    let name =
        value.strip_prefix("refs/heads/").context("Expected a local branch or detached HEAD.")?;
    ensure!(
        !name.is_empty() && git::visible(name, 1024) == name,
        "Unsupported source branch name."
    );
    Ok(Some(name.to_owned()))
}

impl Plan {
    pub async fn read(root: &Path, name: &str) -> Result<Self> {
        let path = root.to_str().context("Unsupported non-UTF-8 worktree path.")?;
        ensure!(git::visible(path, 4096) == path, "Unsupported worktree path.");
        let tree = Worktree::read(root).await?;
        tree.check_location()?;
        validate_name(root, name).await?;
        ensure!(
            git::read(root, &["ls-files", "--unmerged", "-z"]).await?.is_empty(),
            "Resolve the merge conflicts first."
        );
        let source = source(root).await?;
        ensure!(Worktree::read(root).await? == tree, "Repository changed. Review again.");
        tree.check_location()?;
        Ok(Self { tree, source, name: name.to_owned(), tracking: None })
    }

    pub async fn create(&self, valid: impl Fn() -> bool) -> Result<()> {
        let root = &self.tree.root;
        let git = vsr_lsp::find_in_path(if cfg!(windows) { "git.exe" } else { "git" })
            .context("Git is unavailable in the absolute PATH directories.")?;
        let service = vsr_git::GitService::with_binary(git);
        ensure!(
            Self::read(root, &self.name).await? == *self,
            "HEAD or repository changed. Review the branch again."
        );
        ensure!(valid(), "Git selection changed. Review the branch again.");
        service.create_branch(root, &self.name, true).await?;
        ensure!(
            Worktree::read(root).await? == self.tree
                && source(root).await?.as_deref() == Some(&self.name),
            "Git finished but the branch or HEAD changed. Check Source Control before retrying."
        );
        Ok(())
    }
}
