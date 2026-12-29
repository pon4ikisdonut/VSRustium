//! Resolve one conventional tracking relationship using only local refs and
//! configuration. Never guess a remote from a short branch or consult its URL.
use super::{Candidate, Tracking};
use crate::git_roots::{
    branch::{plan, Plan},
    stash::git::{self, Worktree},
};
use anyhow::{bail, ensure, Context as _, Result};
use std::path::Path;

fn mapping<'a>(config: &'a str, qualified: &str) -> Result<(&'a str, bool)> {
    let mut matched = None;
    let mut filters = false;
    for row in config.split_terminator('\0') {
        let (key, value) = row.split_once('\n').context("Invalid Git configuration.")?;
        if let Some(driver) = key.strip_prefix("filter.") {
            // These names are indistinguishable from Git's own attribute
            // states, even with NUL-delimited check-attr output.
            ensure!(
                value.is_empty()
                    || !matches!(driver.rsplit_once('.'), Some(("unset" | "unspecified", _))),
                "A configured filter name is indistinguishable from an inactive attribute."
            );
            filters |= !value.is_empty();
            continue;
        }
        if key.starts_with("branch.") {
            continue;
        }
        if (matches!(key, "core.sparsecheckout" | "core.splitindex" | "index.sparse")
            || key.ends_with(".promisor"))
            && matches!(value.to_ascii_lowercase().as_str(), "false" | "no" | "off" | "0")
        {
            continue;
        }
        let Some(remote) = key.strip_prefix("remote.").and_then(|k| k.strip_suffix(".fetch"))
        else {
            bail!("Partial clones, sparse checkouts and split indexes are not supported for offline branch tracking.");
        };
        let spec = value.strip_prefix('+').unwrap_or(value);
        ensure!(
            spec == format!("refs/heads/*:refs/remotes/{remote}/*"),
            "Custom remote mappings are not supported. Check the remote fetch configuration."
        );
        if qualified.strip_prefix(remote).is_some_and(|tail| tail.starts_with('/')) {
            ensure!(matched.replace(remote).is_none(), "Ambiguous remote mapping for this branch.");
        }
    }
    let remote = matched.context("No configured remote maps to this cached branch.")?;
    ensure!(plan::literal(remote), "Unsupported or ambiguous Git remote name.");
    let name = &qualified[remote.len() + 1..];
    ensure!(plan::literal(name), "Unsupported or ambiguous local branch name.");
    for row in config.split_terminator('\0') {
        if let Some(key) = row.split_once('\n').and_then(|(k, _)| k.strip_prefix("branch.")) {
            ensure!(
                !key.rsplit_once('.')
                    .is_some_and(|(branch, _)| branch.to_lowercase() == name.to_lowercase()),
                "This local branch already has tracking configuration."
            );
        }
    }
    Ok((remote, filters))
}

#[test]
fn standard_fetch_specs_preserve_remote_identity_and_refuse_overlapping_or_hidden_mappings() {
    let origin = "remote.origin.fetch\n+refs/heads/*:refs/remotes/origin/*\0";
    let backup = "remote.backup.fetch\nrefs/heads/*:refs/remotes/backup/*\0";
    assert_eq!(mapping(&format!("{origin}{backup}"), "backup/тема/β").unwrap().0, "backup");
    for bad in ["origin/-f", "origin/HEAD", "missing/topic", "origin/refs/heads/test"] {
        assert!(mapping(origin, bad).is_err());
    }
    for conflict in [
        origin,
        "remote.origin/team.fetch\n+refs/heads/*:refs/remotes/origin/team/*\0",
        "remote.other.fetch\n+refs/heads/*:refs/remotes/origin/*\0",
        "remote.origin.fetch\n^refs/heads/team/*\0",
        "branch.team/demo.merge\nrefs/heads/demo\0",
        "filter.unset.smudge\nunused\0",
        "filter.unspecified.process\nunused\0",
    ] {
        assert!(mapping(&format!("{origin}{conflict}"), "origin/team/demo").is_err());
    }
}

async fn validate_ref(root: &Path, target: &Candidate) -> Result<()> {
    let refs = git::read(
        root,
        &["for-each-ref", "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(symref)"],
    )
    .await?;
    let reference = format!("refs/remotes/{}", target.qualified);
    let mut found = false;
    let lower = target.qualified.to_lowercase();
    let full = reference.to_lowercase();
    for line in std::str::from_utf8(&refs)?.lines() {
        let (key, value) = line.split_once('\0').context("Unexpected Git reference.")?;
        if key == reference {
            ensure!(
                !found && value == format!("commit\0{}\0", target.oid),
                "Remote branch changed or is symbolic. Refresh Source Control."
            );
            found = true;
        } else {
            for prefix in ["refs/", "refs/heads/", "refs/tags/", "refs/remotes/"] {
                if let Some(short) = key.strip_prefix(prefix) {
                    let short = short.to_lowercase();
                    ensure!(
                        short != lower && short != full,
                        "A tag or another reference makes this remote branch ambiguous."
                    );
                }
            }
        }
    }
    ensure!(found, "Cached remote branch disappeared. Refresh Source Control.");
    Ok(())
}

// Both status and switch can otherwise execute clean or smudge programs.
// Probe attributes in bounded batches before either command runs.
async fn check_filters(root: &Path, revision: Option<&str>) -> Result<()> {
    let files = match revision {
        Some(oid) => git::read(root, &["ls-tree", "-r", "-z", "--name-only", oid]).await?,
        None => git::read(root, &["ls-files", "-z"]).await?,
    };
    // Git 2.39 has no check-attr --source. Populate an isolated index from
    // the exact commit without -u, then read its attributes with --cached.
    let index = if let Some(oid) = revision {
        let mut builder = tempfile::Builder::new();
        builder.prefix("vsr-branch-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let dir = builder.tempdir()?;
        ensure!(
            !dir.path().canonicalize()?.starts_with(root),
            "The temporary index must be outside this repository."
        );
        git::populate_private_index(root, &dir, oid)
            .await
            .context("Cannot inspect the target tree in a private index.")?;
        ensure!(dir.path().join("index").symlink_metadata()?.is_file(), "Missing private index.");
        Some(dir)
    } else {
        None
    };
    check_paths(root, index.as_ref(), std::str::from_utf8(&files)?).await
}

pub(super) async fn check_paths(
    root: &Path,
    index: Option<&tempfile::TempDir>,
    mut files: &str,
) -> Result<()> {
    ensure!(files.is_empty() || files.ends_with('\0'), "Incomplete Git file list.");
    while !files.is_empty() {
        // Bound each reply by its largest accepted row, without limiting
        // the request to what fits on a Windows command line.
        let mut reply_size = 0;
        let mut end = 0;
        for path in files.split_terminator('\0') {
            ensure!(!path.is_empty() && path.len() <= 4096, "Unsupported path in Git tree.");
            reply_size += path.len() + "\0filter\0unspecified\0".len();
            if reply_size > git::LIMIT {
                break;
            }
            end += path.len() + 1;
        }
        let (batch, rest) = files.split_at(end);
        files = rest;
        let raw = git::filter_attributes(root, index, batch.as_bytes())
            .await
            .context("Git cannot check checkout filters.")?;
        let mut fields = std::str::from_utf8(&raw)?.split_terminator('\0');
        for path in batch.split_terminator('\0') {
            ensure!(
                fields.next() == Some(path) && fields.next() == Some("filter"),
                "Unexpected Git attribute response."
            );
            ensure!(
                matches!(fields.next(), Some("unspecified" | "unset")),
                "This checkout uses file filters that could run external programs."
            );
        }
        ensure!(raw.ends_with(&[0]) && fields.next().is_none(), "Invalid Git attribute response.");
    }
    Ok(())
}

pub(super) async fn inspect(target: &Candidate) -> Result<Plan> {
    let root = &target.root;
    let bytes = git::read(root, &["config","--null","--get-regexp",
        r"^remote\..*\.(fetch|promisor)$|^branch\..*\.(remote|merge)$|^filter\..*\.(clean|process|smudge)$|^extensions\.partialclone$|^core\.(sparsecheckout|splitindex)$|^index\.sparse$"])
        .await.context("Missing or unreadable local remote mapping.")?;
    let (remote, filters) = mapping(std::str::from_utf8(&bytes)?, &target.qualified)?;
    let name = &target.qualified[remote.len() + 1..];
    let mut review = Plan::read(root, name).await?;
    validate_ref(root, target).await?;
    ensure!(
        git::read(root, &["rev-parse", "--shared-index-path"]).await?.is_empty(),
        "Split indexes are not supported for offline branch tracking."
    );
    if filters {
        ensure!(
            std::env::var_os("GIT_ATTR_SOURCE").is_none(),
            "Unset GIT_ATTR_SOURCE before tracking a branch with configured filters."
        );
        check_filters(root, None).await?;
        check_filters(root, Some(&target.oid)).await?;
    }
    ensure!(
        git::read(
            root,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=dirty"
            ]
        )
        .await?
        .is_empty(),
        "Commit, stash or remove worktree changes and untracked files before tracking a branch."
    );
    review.tracking = Some(Tracking { remote: remote.to_owned(), target: target.clone() });
    Ok(review)
}

pub(super) async fn checkout(review: &Plan, valid: impl Fn() -> bool) -> Result<()> {
    let track = review.tracking.as_ref().context("Missing tracking selection.")?;
    let root = &review.tree.root;
    let bin = vsr_lsp::find_in_path(if cfg!(windows) { "git.exe" } else { "git" })
        .context("Git is unavailable in the absolute PATH directories.")?;
    let service = vsr_git::GitService::with_binary(bin);
    ensure!(
        Worktree::read(root).await? == review.tree && plan::source(root).await? == review.source,
        "HEAD or repository changed. Review again."
    );
    review.tree.check_location()?;
    ensure!(valid(), "Repository selection changed. Review again.");
    let result =
        service.checkout_tracking(root, &track.remote, &review.name, &track.target.oid).await;
    let mut tree = Worktree::read(root)
        .await
        .context("Git ran but HEAD cannot be verified. Check Source Control.")?;
    let branch = plan::source(root)
        .await
        .context("Git ran but the branch is ambiguous. Check Source Control.")?;
    let status =
        format!("HEAD is now {} at {}.", branch.as_deref().unwrap_or("detached"), &tree.head[..12]);
    if let Err(error) = result {
        bail!("{status} {error}");
    }
    let actual_head = std::mem::replace(&mut tree.head, review.tree.head.clone());
    ensure!(
        tree == review.tree
            && actual_head == track.target.oid
            && branch.as_ref() == Some(&review.name),
        "{status} Checkout does not match the reviewed branch. Check Source Control."
    );
    let local = format!("refs/heads/{}", review.name);
    let expected =
        format!("{local}\0refs/remotes/{}\0{}\0{local}\n", track.target.qualified, track.remote);
    let actual = git::read(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)",
            &local,
        ],
    )
    .await
    .with_context(|| format!("{status} Upstream could not be verified."))?;
    ensure!(
        expected.as_bytes() == actual && validate_ref(root, &track.target).await.is_ok(),
        "{status} Upstream or remote branch changed. Check Source Control."
    );
    Ok(())
}
