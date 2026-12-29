//! Read the actual worktree for review, then check the same bytes and index
//! under the editor's coordination locks immediately before handing off to Git.
use super::git::{self, Inventory};
use anyhow::{bail, ensure, Context as _, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path};
use std::sync::Arc;
use std::time::{Duration, Instant};
use vsr_workspace::{coordination_lock_path, FileLockGuard};

pub(super) const MAX_FILES: usize = 512;
const MAX_BYTES: u64 = 1024 * 1024 * 1024;
// Leave room for the executable, options, stash message and quotes under
// Windows' command-line limit. A literal pathspec is mandatory, never optional.
const MAX_ARGUMENT_BYTES: usize = 24 * 1024;
const CHANGED: &str = "Repository or stash changed. Refresh Stashes and review again.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Intent {
    Save { message: String, untracked: bool },
    Apply(usize),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Change {
    pub staged: bool,
    pub untracked: bool,
    base_tracked: bool,
}

type Files = BTreeMap<String, Change>;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Review {
    pub(crate) book: Arc<Inventory>,
    pub intent: Intent,
    pub files: Files,
    pub branch: String,
    fingerprint: [u8; 32],
}

pub(super) fn relative(name: &str) -> Result<&str> {
    ensure!(
        !name.is_empty()
            && name.len() <= 4096
            && !name.ends_with('/')
            && !name.contains("//")
            && !name.split('/').any(|part| part == ".")
            && git::visible(name, 4096) == name
            && Path::new(name).components().all(|part| {
                matches!(part, Component::Normal(s) if !s.eq_ignore_ascii_case(".git"))
            }),
        "Unsupported, nested or unsafe Git path."
    );
    #[cfg(windows)]
    ensure!(
        !name.contains([':', '\\']) && !name.split('/').any(|s| s.ends_with([' ', '.'])),
        "Unsupported Windows Git path."
    );
    Ok(name)
}

pub(super) fn records(bytes: &[u8]) -> Result<impl Iterator<Item = &str>> {
    ensure!(bytes.is_empty() || bytes.ends_with(&[0]), "Incomplete Git records.");
    Ok(std::str::from_utf8(bytes).context("Stashes require UTF-8 paths")?.split_terminator('\0'))
}

pub(super) fn modes<'a>(mut modes: impl Iterator<Item = &'a str>) -> Result<()> {
    ensure!(
        modes.all(|m| matches!(m, "000000" | "100644" | "100755")),
        "Use Git directly for links, special files or submodules."
    );
    Ok(())
}

fn worktree(bytes: &[u8], head: &str, untracked: bool) -> Result<(String, Files)> {
    let mut branch = None;
    let mut revision = None;
    let mut files = Files::new();
    for row in records(bytes)? {
        if let Some(value) = row.strip_prefix("# branch.head ") {
            branch = Some(value.to_owned());
        } else if let Some(value) = row.strip_prefix("# branch.oid ") {
            revision = Some(value);
        } else if row.starts_with("# ") {
            continue;
        } else if row.starts_with("u ") {
            bail!("Resolve existing merge conflicts before using Stash.");
        } else {
            let (name, change) = if let Some(name) = row.strip_prefix("? ") {
                ensure!(untracked, "Unexpected untracked entry.");
                (name, Change { untracked: true, ..Change::default() })
            } else {
                // Disable rename detection so each endpoint has a separate row.
                let parts: Vec<_> = row.splitn(9, ' ').collect();
                ensure!(parts.len() == 9 && parts[0] == "1", "Unsupported Git status record.");
                let xy = parts[1];
                ensure!(xy != ".A", "Stage or unstage intent-to-add files before stashing.");
                // Git cannot match a removed index entry by literal path. With
                // -u it can even create a partial stash before returning an error.
                ensure!(
                    !xy.starts_with('D'),
                    "Unstage the staged deletion or rename before stashing by exact path."
                );
                ensure!(parts[2] == "N...", "Use Git directly for submodule changes.");
                modes(parts[3..6].iter().copied())?;
                (
                    parts[8],
                    Change {
                        staged: !xy.starts_with('.'),
                        base_tracked: parts[3] != "000000",
                        untracked: false,
                    },
                )
            };
            ensure!(
                files.insert(relative(name)?.into(), change).is_none(),
                "Ambiguous Git path. Review the index first."
            );
            ensure!(files.len() <= MAX_FILES, "Stash review supports at most {MAX_FILES} files.");
        }
    }
    ensure!(revision == Some(head), CHANGED);
    Ok((branch.context("Missing Git branch")?, files))
}

// The worktree can be empty at a destination even when the incoming object is
// enormous. Ask Git for uncompressed lengths without materializing the blobs.
#[derive(Default)]
struct BlobBudget {
    bytes: u64,
    seen: BTreeSet<(String, String)>,
}

impl BlobBudget {
    fn charge(&mut self, name: &str, details: &str) -> Result<()> {
        let fields = details.split_ascii_whitespace().collect::<Vec<_>>();
        ensure!(
            fields.len() == 4
                && matches!(fields[0], "100644" | "100755")
                && fields[1] == "blob"
                && git::oid(fields[2]),
            "Unsupported Git object for {name}."
        );
        let size = fields[3].parse::<u64>().context("Missing Git blob size")?;
        // An identical staged copy of this file costs no extra bytes. The
        // same object checked out at a second path counts as another file.
        if self.seen.insert((name.to_owned(), fields[2].to_owned())) {
            ensure!(size <= MAX_BYTES - self.bytes, "Incoming Git blobs exceed 1 GiB.");
            self.bytes += size;
        }
        Ok(())
    }

    async fn check_tree(
        &mut self,
        root: &Path,
        tree: &str,
        files: &Files,
        index: bool,
    ) -> Result<()> {
        ensure!(
            files.keys().map(|name| name.len() + 5).sum::<usize>() <= MAX_ARGUMENT_BYTES,
            "Stash review supports up to 24 KiB of combined path arguments."
        );
        let mut args = vec!["ls-tree", "-rlz", tree, "--"];
        for (name, change) in files {
            if !change.untracked && (!index || change.staged) {
                args.push(name.as_str());
            }
        }
        if args.len() == 4 {
            return Ok(());
        }
        let output = git::read(root, &args).await?;
        for row in records(&output)? {
            let (details, name) = row.split_once('\t').context("Invalid Git tree entry")?;
            ensure!(files.contains_key(name), "Unexpected directory at a reviewed path.");
            self.charge(name, details)?;
        }
        Ok(())
    }
}

async fn stash_files(root: &Path, oid: &str, expected_base: Option<&str>) -> Result<Files> {
    ensure!(git::oid(oid), "Invalid stash ID.");
    let parents = git::read(root, &["rev-list", "-n", "1", "--parents", oid, "--"]).await?;
    let ids = std::str::from_utf8(&parents)?.split_ascii_whitespace().collect::<Vec<_>>();
    ensure!(
        matches!(ids.len(), 3 | 4) && ids[0] == oid && ids.iter().all(|id| git::oid(id)),
        "This entry is not a complete stash."
    );
    ensure!(expected_base.is_none_or(|head| head == ids[1]), CHANGED);
    // A staged edit may have been undone only in the worktree. Include both
    // comparisons because --index restores the staged version as well.
    let mut files = Files::new();
    for (target, staged) in [(oid, false), (ids[2], true)] {
        let output = git::read(
            root,
            &[
                "diff",
                "--raw",
                "-z",
                "--no-renames",
                "--no-textconv",
                "--no-ext-diff",
                "--ignore-submodules=none",
                ids[1],
                target,
                "--",
            ],
        )
        .await?;
        let mut rows = records(&output)?;
        while let Some(header) = rows.next() {
            let details = header.strip_prefix(':').context("Invalid stash diff")?;
            modes(details.split_ascii_whitespace().take(2))?;
            let name = relative(rows.next().context("Missing stash path")?)?;
            let change = files.entry(name.into()).or_default();
            change.base_tracked = !details.starts_with("000000 ");
            change.staged |= staged;
            ensure!(files.len() <= MAX_FILES, "Stash review supports at most {MAX_FILES} files.");
        }
    }
    let mut budget = BlobBudget::default();
    if let Some(tree) = ids.get(3) {
        let output = git::read(root, &["ls-tree", "-rlz", tree, "--"]).await?;
        for row in records(&output)? {
            let (details, name) = row.split_once('\t').context("Invalid untracked stash entry")?;
            budget.charge(name, details)?;
            let change = Change { untracked: true, ..Change::default() };
            ensure!(
                files.insert(relative(name)?.into(), change).is_none(),
                "Ambiguous stash path."
            );
            ensure!(files.len() <= MAX_FILES, "Stash review supports at most {MAX_FILES} files.");
        }
    }
    if expected_base.is_none() {
        budget.check_tree(root, oid, &files, false).await?;
        budget.check_tree(root, ids[2], &files, true).await?;
    }
    Ok(files)
}

// A clean tracked tree can still contain untracked or ignored files where the
// stash wants to write. Git may otherwise restore only part of the entry.
async fn check_layout(root: &Path, files: &Files) -> Result<()> {
    let mut tracked = BTreeSet::new();
    let mut args = vec!["ls-files", "--cached", "-v", "-z", "--"];
    args.extend(files.keys().map(String::as_str));
    let result = git::read(root, &args).await?;
    for row in records(&result)? {
        let name = row
            .strip_prefix("H ")
            .context("Use Git directly for sparse, unmerged or assume-unchanged paths.")?;
        ensure!(files.contains_key(name), "A directory now occupies a stash path.");
        tracked.insert(name);
    }
    for (name, change) in files {
        ensure!(
            tracked.contains(name.as_str()) == change.base_tracked,
            "The path {name} was moved, added or removed on this branch. Review it in Git."
        );
    }
    Ok(())
}

fn open_reviewed(path: &Path, expected: &fs::Metadata) -> Result<fs::File> {
    let file = crate::file_access::open_regular(path)?;
    crate::file_access::verify_file(path, expected, &file).context(CHANGED)?;
    Ok(file)
}

fn fingerprint(
    root: &Path,
    files: &Files,
    applying: bool,
    status: &[u8],
    deadline: Instant,
) -> Result<[u8; 32]> {
    let mut hash = Sha256::new();
    hash.update(Sha256::digest(status));
    let mut remaining = MAX_BYTES;
    let mut buffer = [0; 65536];
    for (name, change) in files {
        ensure!(Instant::now() < deadline, "Stash inspection expired.");
        let path = root.join(name);
        hash.update(name.as_bytes());
        hash.update([0]);
        let meta = match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                // Check ancestors too. An absent file below a linked directory
                // must never lead a restore outside this worktree.
                for dir in path.ancestors().skip(1) {
                    match dir.symlink_metadata() {
                        Ok(m) => {
                            ensure!(
                                m.is_dir() && dir.canonicalize()? == dir,
                                "Linked directory for {name}."
                            );
                            break;
                        }
                        Err(e) if e.kind() == ErrorKind::NotFound => continue,
                        Err(e) => return Err(e.into()),
                    }
                }
                hash.update([0]);
                continue;
            }
            result => result?,
        };
        ensure!(!applying || change.base_tracked, "An existing file would collide with {name}.");
        ensure!(
            meta.is_file() && path.canonicalize()? == path,
            "Unsupported or linked path: {name}"
        );
        ensure!(meta.len() <= remaining, "Stash review exceeds 1 GiB.");
        hash.update([1]);
        hash.update(meta.len().to_le_bytes());
        let mut source = open_reviewed(&path, &meta)?.take(meta.len() + 1);
        let mut read = 0;
        loop {
            ensure!(Instant::now() < deadline, "Stash inspection expired.");
            let count = source.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            read += count as u64;
            hash.update(&buffer[..count]);
        }
        ensure!(read == meta.len(), CHANGED);
        crate::file_access::verify_file(&path, &meta, source.get_ref()).context(CHANGED)?;
        remaining -= read;
    }
    Ok(hash.finalize().into())
}

impl Review {
    pub(super) async fn prepare(book: Arc<Inventory>, intent: Intent) -> Result<Self> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let root = &book.root;
        let include = match &intent {
            Intent::Save { message, untracked } => {
                ensure!(
                    message.len() <= 1024 && git::visible(message, 1024) == *message,
                    "Use a one-line stash message up to 1024 UTF-8 bytes."
                );
                *untracked
            }
            Intent::Apply(index) => {
                ensure!(book.entries.get(*index).is_some(), "Choose an existing stash.");
                false
            }
        };
        ensure!(*book == Inventory::read(root).await?, CHANGED);
        book.check_location()?;
        let status = git::read(
            root,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "--no-ahead-behind",
                "--no-renames",
                "--ignore-submodules=none",
                "-z",
                if include { "--untracked-files=all" } else { "--untracked-files=no" },
            ],
        )
        .await?;
        let (branch, mut files) = worktree(&status, &book.head, include)?;
        if let Intent::Apply(index) = intent {
            ensure!(
                files.is_empty(),
                "Commit or stash current tracked changes before applying a stash."
            );
            files = stash_files(root, &book.entries[index].oid, None).await?;
        }
        ensure!(!files.is_empty(), "No changes to stash or restore for this selection.");
        let applying = matches!(intent, Intent::Apply(_));
        if applying {
            check_layout(root, &files).await?;
        } else {
            // A push restores the reviewed tracked paths from HEAD.
            BlobBudget::default().check_tree(root, &book.head, &files, false).await?;
        }
        tokio::task::spawn_blocking(move || {
            let fingerprint = fingerprint(&book.root, &files, applying, &status, deadline)?;
            Ok(Self { book, intent, files, branch, fingerprint })
        })
        .await?
    }

    pub(super) fn lock(&self) -> Result<Vec<FileLockGuard>> {
        self.book.check_location()?;
        // Worktrees can share a single refs/stash. Coordinate them even across
        // app windows and reserve every reviewed editor destination.
        let paths = std::iter::once(self.book.common.join("refs/stash"))
            .chain(self.files.keys().map(|p| self.book.root.join(p)));
        paths
            .map(|path| {
                FileLockGuard::try_lock_exclusive(&coordination_lock_path(&path))
                    .with_context(|| format!("Another write is active for {}", path.display()))
            })
            .collect()
    }

    pub(super) async fn verify(&self, valid: impl Fn() -> bool) -> Result<()> {
        ensure!(valid(), "Stash request cancelled.");
        let current = Self::prepare(self.book.clone(), self.intent.clone()).await?;
        ensure!(current == *self, "Changes since review. Refresh Stashes and review again.");
        let root = &self.book.root;
        ensure!(Inventory::read(root).await? == *self.book, CHANGED);
        self.book.check_location()?;
        ensure!(valid(), "Stash request cancelled.");
        Ok(())
    }

    pub(super) async fn run(&self) -> Result<()> {
        let root = &self.book.root;
        match &self.intent {
            Intent::Save { message, untracked } => {
                let flag =
                    if *untracked { "--include-untracked" } else { "--no-include-untracked" };
                let mut args = vec!["stash", "push", flag];
                let text = format!("--message={}", message.trim());
                if !message.trim().is_empty() {
                    args.push(&text);
                }
                // Always supply the reviewed literal paths. A whole-tree push
                // could also collect files created while Git was starting up.
                let paths = self.files.keys().map(|name| format!("./{name}")).collect::<Vec<_>>();
                ensure!(!paths.is_empty(), "No paths were reviewed.");
                args.push("--");
                args.extend(paths.iter().map(String::as_str));
                git::write(root, &args).await
            }
            Intent::Apply(index) => {
                let oid = &self.book.entries[*index].oid;
                git::write(root, &["stash", "apply", "--index", "--quiet", oid]).await
            }
        }
    }

    pub(super) async fn verify_saved(&self, oid: &str) -> Result<()> {
        let root = &self.book.root;
        let stored = stash_files(root, oid, Some(&self.book.head)).await?;
        ensure!(stored == self.files, "The saved paths or stages differ from the review.");
        let mut args =
            vec!["status", "--porcelain=v2", "--no-renames", "--untracked-files=all", "-z", "--"];
        args.extend(self.files.keys().map(String::as_str));
        ensure!(
            git::read(root, &args).await?.is_empty(),
            "Some reviewed changes remain in the worktree."
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stash_rejects_a_swapped_path_even_if_the_open_handle_still_has_the_same_text() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let path = root.join("current");
        let replacement = root.join("replacement");
        fs::write(&path, "text")?;
        fs::write(&replacement, "text")?;
        let meta = path.symlink_metadata()?;
        let opened = open_reviewed(&path, &meta)?;
        fs::File::options().write(true).open(&replacement)?.set_modified(meta.modified()?)?;
        fs::rename(&path, root.join("old"))?;
        fs::rename(replacement, &path)?;
        assert!(crate::file_access::verify_file(&path, &meta, &opened).is_err());
        assert_eq!(fs::read_to_string(path)?, "text");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn stash_rejects_replacement_after_inspection() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let path = root.join("current");
        let old = root.join("old");
        fs::write(&path, "text")?;
        let meta = path.symlink_metadata()?;
        open_reviewed(&path, &meta)?;
        fs::rename(&path, &old)?;
        fs::write(&path, "text")?;
        assert!(open_reviewed(&path, &meta).is_err());
        fs::remove_file(&path)?;
        std::os::unix::fs::symlink(&old, &path)?;
        assert!(open_reviewed(&path, &meta).is_err());
        fs::remove_file(&path)?;
        rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR)?;
        assert!(open_reviewed(&path, &meta).is_err());
        Ok(())
    }

    #[test]
    fn incoming_blobs_count_distinct_paths_and_index_versions_without_allocating_content() {
        let mut budget = BlobBudget::default();
        let large = format!("100644 blob {}   {}", "a".repeat(40), MAX_BYTES - 7);
        let other = format!("100644 blob {}   7", "b".repeat(64));
        budget.charge("work.txt", &large).unwrap();
        budget.charge("work.txt", &large).unwrap();
        budget.charge("work.txt", &other).unwrap();
        assert_eq!(budget.bytes, MAX_BYTES);
        let error = budget.charge("copy.txt", &other).unwrap_err();
        assert!(error.to_string().contains("1 GiB"));
        assert!(budget.charge("missing.txt", "100644 blob missing -").is_err());
    }
}
