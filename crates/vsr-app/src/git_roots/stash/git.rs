//! Stash operations use a pinned worktree, bounded binary records and no shell.
//! Never select an entry by a moving reflog number when applying it.
pub(crate) use crate::ui::review::visible;
use anyhow::{bail, ensure, Context as _, Result};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

pub(crate) const LIMIT: usize = 4 * 1024 * 1024;
pub(crate) const MAX_STASHES: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub oid: String,
    pub subject: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Inventory {
    worktree: Worktree,
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

impl std::ops::Deref for Inventory {
    type Target = Worktree;

    fn deref(&self) -> &Worktree {
        &self.worktree
    }
}

/// Shared identity for actions reviewed against a specific local HEAD.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Worktree {
    pub root: PathBuf,
    pub head: String,
    pub common: PathBuf,
    git_dir: PathBuf,
    identities: [Identity; 3],
}

// A different checkout can be placed at the same name with the same HEAD.
#[derive(Debug, PartialEq, Eq)]
struct Identity(u64, u64);

fn identity(path: &Path) -> Result<Identity> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir() && path.canonicalize()? == path, "Repository location changed.");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(Identity(meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, "Unexpected repository link.");
        Ok(Identity(0, meta.creation_time()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let time = meta.created()?.duration_since(std::time::UNIX_EPOCH)?;
        Ok(Identity(time.as_secs(), u64::from(time.subsec_nanos())))
    }
}

pub(crate) fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

struct Output {
    status: ExitStatus,
    bytes: Vec<u8>,
    truncated: bool,
    stderr: String,
}

async fn drain(mut pipe: impl AsyncRead + Unpin, cap: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = [0; 8192];
    let mut bytes = Vec::new();
    let mut cut = false;
    loop {
        let n = pipe.read(&mut buf).await?;
        if n == 0 {
            return Ok((bytes, cut));
        }
        let keep = n.min(cap - bytes.len());
        bytes.extend_from_slice(&buf[..keep]);
        cut |= keep < n;
    }
}

async fn command(
    root: &Path,
    args: &[&str],
    read_only: bool,
    private: Option<&tempfile::TempDir>,
    paths: Option<&[u8]>,
) -> Result<Output> {
    let git = vsr_lsp::find_in_path(if cfg!(windows) { "git.exe" } else { "git" })
        .context("Git is unavailable in the absolute PATH directories.")?;
    let mut cmd = Command::new(git);
    // A terminal can launch this app with an inherited index, namespace or
    // worktree. Do not let those override the repository selected in the UI.
    for name in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_NAMESPACE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
        "GIT_SHALLOW_FILE",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
        "GIT_GLOB_PATHSPECS",
        "GIT_NOGLOB_PATHSPECS",
        "GIT_ICASE_PATHSPECS",
        "GIT_ATTR_SOURCE",
        "GIT_EXTERNAL_DIFF",
    ] {
        cmd.env_remove(name);
    }
    cmd.current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("LC_ALL", "C")
        .args([
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "color.ui=false",
            "-c",
            "log.showSignature=false",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(read_only);
    if args.first() != Some(&"rev-parse") {
        // A vanished .git must not silently redirect the operation to a parent.
        if let Some(dir) = private.filter(|_| args.first() == Some(&"update-index")) {
            // Even cacheinfo can inspect other racy entries when writing
            // the index. Keep their worktree files and filters out of reach.
            let empty = dir.path().join("work");
            std::fs::create_dir(&empty)?;
            let git_dir = root.join(".git");
            let marker =
                crate::tasks::variables::command_path(&git_dir).map_err(anyhow::Error::msg)?;
            cmd.current_dir(&empty).arg(format!("--git-dir={marker}")).arg("--work-tree=.");
        } else {
            cmd.args(["--git-dir=.git", "--work-tree=."]);
        }
    }
    // Older Git versions may not honor GIT_NO_LAZY_FETCH. Local object
    // inspections must not contact a promisor remote to fetch missing data.
    if private.is_some()
        || paths.is_some()
        || (read_only
            && matches!(
                args.first().copied(),
                Some(
                    "for-each-ref"
                        | "ls-files"
                        | "check-attr"
                        | "ls-tree"
                        | "cat-file"
                        | "rev-parse"
                        | "log"
                        | "diff-tree"
                        | "stash"
                )
            ))
    {
        cmd.env("GIT_ALLOW_PROTOCOL", "").env_remove("GIT_ATTR_SOURCE");
    }
    if paths.is_some() {
        cmd.stdin(Stdio::piped());
    }
    if let Some(dir) = private {
        // Never allow an index probe to fall back to the worktree index.
        ensure!(dir.path().is_absolute() && read_only, "Expected a private absolute index path.");
        let index = dir.path().join("index");
        let index = crate::tasks::variables::command_path(&index).map_err(anyhow::Error::msg)?;
        cmd.env("GIT_INDEX_FILE", index.as_ref()).args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.splitIndex=false",
            "-c",
            "core.sparseCheckout=false",
            "-c",
            "index.sparse=false",
            "-c",
            "submodule.recurse=false",
            "-c",
            "maintenance.auto=false",
        ]);
    }
    if args.starts_with(&["stash", "apply"]) {
        // Git's merge strategy can otherwise redirect edits to unreviewed
        // locations when another branch has moved a directory or file.
        cmd.args(["-c", "merge.renames=false", "-c", "merge.directoryRenames=false"]);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.args(args).spawn().context("Cannot start Git")?;
    let stdout = child.stdout.take().context("Missing Git output")?;
    let stderr = child.stderr.take().context("Missing Git errors")?;
    // check-attr can fill its output pipe while it is still reading paths.
    let stdin = child.stdin.take();
    let send = async move {
        if let (Some(mut pipe), Some(paths)) = (stdin, paths) {
            pipe.write_all(paths).await?;
        }
        Ok::<(), std::io::Error>(())
    };
    let (status, (bytes, truncated), (errors, _), ()) = tokio::try_join!(
        child.wait(),
        drain(stdout, if read_only { LIMIT } else { 8192 }),
        drain(stderr, 8192),
        send
    )?;
    Ok(Output {
        status,
        bytes,
        truncated,
        stderr: String::from_utf8_lossy(&errors).trim().to_owned(),
    })
}

pub(crate) async fn read(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    inspect(root, args, None, None).await
}

pub(crate) async fn populate_private_index(
    root: &Path,
    dir: &tempfile::TempDir,
    commit: &str,
) -> Result<()> {
    ensure!(oid(commit), "Expected a full commit ID.");
    inspect(
        root,
        &["read-tree", "--no-recurse-submodules", "--no-sparse-checkout", commit],
        Some(dir),
        None,
    )
    .await?;
    Ok(())
}

pub(crate) async fn filter_attributes(
    root: &Path,
    private: Option<&tempfile::TempDir>,
    paths: &[u8],
) -> Result<Vec<u8>> {
    ensure!(paths.len() <= LIMIT && paths.ends_with(&[0]), "Invalid attribute query.");
    let args: &[&str] = if private.is_some() {
        &["check-attr", "--cached", "--stdin", "-z", "filter"]
    } else {
        &["check-attr", "--stdin", "-z", "filter"]
    };
    inspect(root, args, private, Some(paths)).await
}

pub(crate) async fn inspect(
    root: &Path,
    args: &[&str],
    private: Option<&tempfile::TempDir>,
    paths: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let output =
        tokio::time::timeout(Duration::from_secs(30), command(root, args, true, private, paths))
            .await
            .context("Git inspection timed out")??;
    let different = args.starts_with(&["diff", "--no-index"]) && output.status.code() == Some(1);
    if !output.status.success() && !different {
        bail!("Git inspection failed. {}", visible(&output.stderr, 512));
    }
    ensure!(!output.truncated, "Git inspection exceeded 4 MiB. Review a smaller change set.");
    Ok(output.bytes)
}

/// Run the built-in three-way text comparison on private copies. Unlike
/// most Git subcommands, 1..=127 is a successful count of conflict blocks.
pub(crate) async fn merge_view(
    root: &Path,
    [current, base, incoming]: [&str; 3],
    marker_size: usize,
) -> Result<Vec<u8>> {
    let marker_option = format!("--marker-size={marker_size}");
    let output = command(
        root,
        &[
            "merge-file",
            "--stdout",
            "--zdiff3",
            &marker_option,
            "-L",
            "Current",
            "-L",
            "Base",
            "-L",
            "Incoming",
            "--",
            current,
            base,
            incoming,
        ],
        true,
        None,
        None,
    )
    .await?;
    ensure!(
        matches!(output.status.code(), Some(1..=127)) && !output.truncated,
        "Git could not reproduce a text conflict. Check the index and Git zdiff3 support."
    );
    Ok(output.bytes)
}

fn parse_entries(bytes: &[u8]) -> Result<(Vec<Entry>, bool)> {
    if bytes.is_empty() {
        return Ok((Vec::new(), false));
    }
    let mut values = bytes.strip_suffix(&[0]).context("Incomplete stash list")?.split(|&b| b == 0);
    let mut entries = Vec::new();
    while let Some(raw) = values.next() {
        let id = std::str::from_utf8(raw)?;
        ensure!(oid(id), "Invalid stash object ID.");
        let subject = values.next().context("Incomplete stash subject")?;
        entries.push(Entry {
            oid: id.into(),
            subject: visible(&String::from_utf8_lossy(subject), 1024),
        });
    }
    let truncated = entries.len() > MAX_STASHES;
    entries.truncate(MAX_STASHES);
    Ok((entries, truncated))
}

impl Inventory {
    pub(super) async fn read(root: &Path) -> Result<Self> {
        let worktree = Worktree::read(root).await?;
        let max = format!("--max-count={}", MAX_STASHES + 1);
        let data =
            read(root, &["stash", "list", "-z", &max, "--format=%H%x00%gs", "--no-color"]).await?;
        let (entries, truncated) = parse_entries(&data)?;
        Ok(Self { worktree, entries, truncated })
    }

    pub(super) fn check_location(&self) -> Result<()> {
        self.worktree.check_location()?;
        check_marker(&self.common, "refs/stash.lock")
    }
}

impl Worktree {
    pub(crate) async fn read(root: &Path) -> Result<Self> {
        let repo = identity(root)?;
        let marker = root.join(".git").symlink_metadata().context("Missing Git worktree marker")?;
        ensure!(marker.is_dir() || marker.is_file(), "Unsupported Git worktree marker.");
        let bytes = read(
            root,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-dir",
                "--git-common-dir",
                "HEAD",
            ],
        )
        .await
        .context("An existing local Git commit is required")?;
        let mut fields = std::str::from_utf8(&bytes)?.lines();
        let mut path = || -> Result<PathBuf> {
            let path = Path::new(fields.next().context("Missing Git path")?);
            ensure!(path.is_absolute(), "Expected an absolute Git path.");
            Ok(path.canonicalize()?)
        };
        ensure!(path()? == root, "Repository root changed. Refresh Source Control.");
        let git_dir = path()?;
        let common = path()?;
        let head = fields.next().context("Missing HEAD")?;
        ensure!(oid(head) && fields.next().is_none(), "Unexpected Git repository identity.");
        let identities = [repo, identity(&git_dir)?, identity(&common)?];
        Ok(Self { root: root.to_owned(), head: head.to_owned(), git_dir, common, identities })
    }

    pub(crate) fn check_identity(&self) -> Result<()> {
        let current = [identity(&self.root)?, identity(&self.git_dir)?, identity(&self.common)?];
        ensure!(current == self.identities, "Repository was replaced. Review again.");
        Ok(())
    }

    pub(crate) fn check_location(&self) -> Result<()> {
        self.check_operation(false)?;
        check_marker(&self.git_dir, "MERGE_HEAD")
    }

    // The resolution writer separately pins a single regular MERGE_HEAD.
    // Only the final validation runs with our own index.lock already held.
    pub(crate) fn check_merge_location(&self, locked: bool) -> Result<()> {
        self.check_operation(locked)?;
        check_marker(&self.git_dir, "MERGE_HEAD.lock")
    }

    fn check_operation(&self, locked: bool) -> Result<()> {
        self.check_identity()?;
        if !locked {
            check_marker(&self.git_dir, "index.lock")?;
        }
        for marker in [
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-apply",
            "rebase-merge",
            "sequencer",
            "HEAD.lock",
            "BISECT_START",
        ] {
            check_marker(&self.git_dir, marker)?;
        }
        check_marker(&self.common, "packed-refs.lock")?;
        Ok(())
    }
}

fn check_marker(directory: &Path, marker: &str) -> Result<()> {
    match directory.join(marker).symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => bail!("Finish the active Git operation first ({marker})."),
    }
}

pub(super) async fn write(root: &Path, args: &[&str]) -> Result<()> {
    // Do not kill Git partway through a worktree update. No deletion or
    // cleanup command follows a failure, including an apply conflict.
    let output = command(root, args, false, None, None).await?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.bytes);
        let details = format!("{} {}", output.stderr, stdout.trim());
        bail!("Git returned {}. {}", output.status, visible(details.trim(), 768));
    }
    Ok(())
}
