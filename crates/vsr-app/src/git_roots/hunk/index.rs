//! A hunk replaces an exact line interval of the original index blob.
//! Never invoke a patch matcher or pass the worktree path to a Git writer.
mod resolution;
use super::{git, Attributes};
use anyhow::{ensure, Context, Result};
pub(crate) use resolution::Resolution;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use vsr_git::{DiffHunk, FileDiff};

const TEXT: usize = 512 * 1024;
const CHANGED: &str = "File, index or HEAD changed. Review the changes again.";

fn bytes(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(
        crate::file_access::regular(&meta, false) && path.canonicalize()? == path,
        "Expected an ordinary local file."
    );
    ensure!(meta.len() <= limit as u64, "File or index exceeds the hunk limit.");
    let file = crate::file_access::open_regular(path)?;
    let mut data = Vec::with_capacity(meta.len() as usize);
    (&file).take(meta.len() + 1).read_to_end(&mut data)?;
    crate::file_access::verify_file(path, &meta, &file)?;
    ensure!(data.len() as u64 == meta.len(), CHANGED);
    Ok(data)
}

fn head(tree: &git::Worktree) -> Result<Vec<u8>> {
    let name = bytes(&tree.common.join("HEAD"), 4096)?;
    let reference = std::str::from_utf8(&name)?.trim_end();
    if let Some(branch) = reference.strip_prefix("ref: refs/heads/") {
        super::validate(branch)?;
        let value = bytes(&tree.common.join("refs/heads").join(branch), 128)
            .context("Hunk staging requires a loose local branch or detached HEAD.")?;
        ensure!(std::str::from_utf8(&value)?.trim_end() == tree.head, CHANGED);
    } else {
        ensure!(reference == tree.head, CHANGED);
    }
    Ok(name)
}

fn saved(root: &Path, name: &str) -> Result<Vec<u8>> {
    let path = root.join(name);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            path.symlink_metadata()?.permissions().mode() & 0o111 == 0,
            "Executable mode changes require whole-file staging."
        );
    }
    bytes(&path, TEXT)
}

// A prepared index can wait in the UI queue. Recheck the local inputs to
// Git's attribute lookup without spawning Git while holding index.lock.
fn local_rules(root: &Path, name: &str) -> Result<[u8; 32]> {
    let git = root.join(".git");
    let local = [git.join("config"), git.join("config.worktree"), git.join("info/attributes")];
    let parents = Path::new(name).ancestors().skip(1).map(|p| root.join(p).join(".gitattributes"));
    let mut remaining = TEXT;
    let mut digest = Sha256::new();
    for (n, path) in local.into_iter().chain(parents).enumerate() {
        ensure!(n < 67, "Too many attribute directories for hunk staging.");
        match path.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => digest.update([0]),
            Err(error) => return Err(error.into()),
            Ok(_) => {
                let data = bytes(&path, remaining)?;
                remaining -= data.len();
                digest.update([1]);
                digest.update(Sha256::digest(data));
            }
        }
    }
    Ok(digest.finalize().into())
}

fn object(record: &[u8], prefix: &str, suffix: &str) -> Result<String> {
    let id = std::str::from_utf8(record)?
        .strip_prefix(prefix)
        .and_then(|row| row.strip_suffix(suffix))
        .filter(|id| git::oid(id))
        .context("Only existing, tracked regular files with unchanged mode are supported.")?;
    Ok(id.into())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub tree: git::Worktree,
    reference: Vec<u8>,
    index: [u8; 32],
    work: [u8; 32],
    clean: [u8; 32],
    local_rules: [u8; 32],
    attributes: Attributes,
    conversion: Option<(String, String)>,
    merge_head: Option<String>,
}

struct Sources {
    snapshot: Snapshot,
    head_oid: String,
    original: Vec<u8>,
    left: String,
    right: String,
}

pub(crate) struct Prepared {
    file: tempfile::NamedTempFile,
    digest: [u8; 32],
    pub staged: bool,
    pub unstaged: bool,
}

// Git normalizes unambiguously textual, uniform CRLF when explicitly requested
// or when core.autocrlf=true and the existing index blob has no CR. Never
// ask Git to run clean drivers on a path or convert HEAD or index bytes.
async fn normalize(
    root: &Path,
    work: &mut Vec<u8>,
    rules: &Attributes,
) -> Result<Option<(String, String)>> {
    if !work.contains(&b'\r') {
        return Ok(None);
    }
    ensure!(
        work.split_inclusive(|&byte| byte == b'\n')
            .all(|line| { line.strip_suffix(b"\r\n").is_some_and(|body| !body.contains(&b'\r')) }),
        "Mixed or bare CR line endings require whole-file staging."
    );
    let setting = |key: &'static str| async move {
        let value = git::read(root, &["config", "--default", "false", "--get", key]).await?;
        Ok::<_, anyhow::Error>(std::str::from_utf8(&value)?.trim_end().to_ascii_lowercase())
    };
    let auto = setting("core.autocrlf").await?;
    let safe = setting("core.safecrlf").await?;
    let explicit = rules.text && rules.crlf.is_some();
    ensure!(
        matches!(auto.as_str(), "true" | "false" | "input") && (explicit || auto == "true"),
        "CRLF requires core.autocrlf=true or explicit text and eol attributes."
    );
    ensure!(
        safe == "false"
            || (matches!(safe.as_str(), "true" | "warn") && rules.crlf.unwrap_or(auto == "true")),
        "Cannot guarantee a safe CRLF round trip."
    );
    work.retain(|&byte| byte != b'\r');
    Ok(Some((auto, safe)))
}

async fn capture(
    root: &Path,
    name: &str,
    attributes: Attributes,
    merging: bool,
) -> Result<(Snapshot, Vec<u8>, Vec<u8>)> {
    ensure!(!attributes.unsupported, "Git file attributes require whole-file staging.");
    let tree = git::Worktree::read(root).await?;
    ensure!(root.join(".git") == tree.common, "Linked worktrees require whole-file staging.");
    let merge_head = if merging {
        tree.check_merge_location(false)?;
        Some(resolution::incoming(&tree)?)
    } else {
        tree.check_location()?;
        None
    };
    ensure!(
        git::read(root, &["rev-parse", "--shared-index-path"])
            .await?
            .iter()
            .all(u8::is_ascii_whitespace),
        "Split indexes require whole-file staging."
    );
    let reference = head(&tree)?;
    let original = bytes(&tree.common.join("index"), git::LIMIT)?;
    let mut work = saved(root, name)?;
    let raw = Sha256::digest(&work).into();
    let conversion = normalize(root, &mut work, &attributes).await?;
    let snapshot = Snapshot {
        tree,
        reference,
        index: Sha256::digest(&original).into(),
        work: raw,
        clean: Sha256::digest(&work).into(),
        local_rules: local_rules(root, name)?,
        attributes,
        conversion,
        merge_head,
    };
    Ok((snapshot, original, work))
}

async fn sources(root: &Path, name: &str, staged: bool, attributes: Attributes) -> Result<Sources> {
    let (snapshot, original, work) = capture(root, name, attributes, false).await?;
    let entry = git::read(root, &["ls-files", "-sv", "-z", "--", name]).await?;
    let index_oid = object(&entry, "H 100644 ", &format!(" 0\t{name}\0"))?;
    let base = git::read(root, &["ls-tree", "-z", &snapshot.tree.head, "--", name]).await?;
    let head_oid = object(&base, "100644 blob ", &format!("\t{name}\0"))?;
    let index = git::read(root, &["cat-file", "blob", &index_oid]).await?;
    let base = git::read(root, &["cat-file", "blob", &head_oid]).await?;
    for data in [&work, &index, &base] {
        ensure!(
            data.len() <= TEXT
                && (data.is_empty() || data.ends_with(b"\n"))
                && std::str::from_utf8(data).is_ok_and(|s| crate::ui::review::code(s) == s),
            "Hunk staging requires UTF-8 text up to 512 KiB, LF blobs and a final newline."
        );
    }
    let (left, right) = if staged { (base, index) } else { (index, work) };
    Ok(Sources {
        snapshot,
        head_oid,
        original,
        left: String::from_utf8(left)?,
        right: String::from_utf8(right)?,
    })
}

pub(super) fn private(root: &Path) -> Result<tempfile::TempDir> {
    let temp = std::env::temp_dir().canonicalize()?;
    ensure!(!temp.starts_with(root), "Temporary storage is inside the worktree.");
    let mut builder = tempfile::Builder::new();
    builder.prefix("vsr-hunk-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    Ok(builder.tempdir_in(temp)?)
}

pub(super) async fn review(
    root: &Path,
    name: &str,
    staged: bool,
    rules: Attributes,
) -> Result<(FileDiff, Snapshot)> {
    let source = sources(root, name, staged, rules).await?;
    let dir = private(root)?;
    let old = dir.path().join("before");
    let new = dir.path().join("after");
    fs::write(&old, source.left)?;
    fs::write(&new, source.right)?;
    let old = crate::tasks::variables::command_path(&old).map_err(anyhow::Error::msg)?;
    let new = crate::tasks::variables::command_path(&new).map_err(anyhow::Error::msg)?;
    let data = git::inspect(
        root,
        &[
            "diff",
            "--no-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--unified=3",
            "--",
            &old,
            &new,
        ],
        Some(&dir),
        None,
    )
    .await?;
    let diff = vsr_git::parse_unified_diff(std::str::from_utf8(&data)?, name, staged);
    source.snapshot.verify(name)?;
    Ok((diff, source.snapshot))
}

fn interval(text: &str, hunk: &DiffHunk, old: bool) -> Result<std::ops::Range<usize>> {
    let (start, count) =
        if old { (hunk.old_start, hunk.old_count) } else { (hunk.new_start, hunk.new_count) };
    let skip = if count == 0 { start } else { start.checked_sub(1).context(CHANGED)? };
    let mut lines = text.split_inclusive('\n');
    let mut offset = 0;
    for _ in 0..skip {
        offset += lines.next().context(CHANGED)?.len();
    }
    let first = offset;
    let mut seen = 0;
    for line in &hunk.lines {
        let number = if old { line.old_line } else { line.new_line };
        if let Some(number) = number {
            let raw = lines.next().context(CHANGED)?;
            ensure!(
                number == start + seen && raw.strip_suffix('\n') == Some(line.content.as_str()),
                CHANGED
            );
            offset += raw.len();
            seen += 1;
        }
    }
    ensure!(seen == count, CHANGED);
    Ok(first..offset)
}

impl Sources {
    fn replace(mut self, h: &DiffHunk, staged: bool) -> Result<String> {
        let old = interval(&self.left, h, true)?;
        let new = interval(&self.right, h, false)?;
        if staged {
            self.right.replace_range(new, &self.left[old]);
            Ok(self.right)
        } else {
            self.left.replace_range(old, &self.right[new]);
            Ok(self.left)
        }
    }
}

impl Snapshot {
    fn check_location(&self, locked: bool) -> Result<()> {
        if let Some(merge_head) = &self.merge_head {
            self.tree.check_merge_location(locked)?;
            ensure!(*merge_head == resolution::incoming(&self.tree)?, CHANGED);
        } else if locked {
            self.tree.check_identity()?;
        } else {
            self.tree.check_location()?;
        }
        Ok(())
    }

    fn verify(&self, name: &str) -> Result<()> {
        self.tree.check_identity()?;
        let original = bytes(&self.tree.common.join("index"), git::LIMIT)?;
        let work = saved(&self.tree.root, name)?;
        ensure!(
            Sha256::digest(original)[..] == self.index
                && Sha256::digest(work)[..] == self.work
                && local_rules(&self.tree.root, name)? == self.local_rules
                && head(&self.tree)? == self.reference,
            CHANGED
        );
        Ok(())
    }

    pub(super) async fn prepare(&self, diff: &FileDiff, n: usize) -> Result<Prepared> {
        let root = &self.tree.root;
        let name = &diff.path;
        let rules = super::attributes(root, name).await?;
        ensure!(rules == self.attributes, "File attributes changed. Refresh the diff.");
        let mut source = sources(root, name, diff.staged, rules).await?;
        ensure!(source.snapshot == *self, CHANGED);
        let original = std::mem::take(&mut source.original);
        let head_oid = source.head_oid.clone();
        let text = source.replace(diff.hunks.get(n).context(CHANGED)?, diff.staged)?;
        self.prepare_blob(name, &head_oid, &original, text.as_bytes()).await
    }

    async fn prepare_blob(
        &self,
        name: &str,
        head_oid: &str,
        original: &[u8],
        text: &[u8],
    ) -> Result<Prepared> {
        let root = &self.tree.root;
        let dir = private(root)?;
        let index = dir.path().join("index");
        fs::write(&index, original)?;
        let expected =
            git::inspect(root, &["hash-object", "--no-filters", "--stdin"], Some(&dir), Some(text))
                .await?;
        let oid = std::str::from_utf8(&expected)?.trim_end();
        ensure!(git::oid(oid), "Invalid blob ID.");
        // hash-object -w may refresh an existing loose object or create a
        // fan-out directory. Never follow either location into the worktree.
        self.check_location(false)?;
        let objects = self.tree.common.join("objects");
        let parent = objects.join(&oid[..2]);
        let blob = parent.join(&oid[2..]);
        for path in [&objects, &parent, &blob] {
            match path.symlink_metadata() {
                Ok(meta) => ensure!(
                    crate::file_access::regular(&meta, path != &blob)
                        && path.canonicalize()? == *path,
                    "Linked Git object storage is unsupported."
                ),
                Err(e) if path != &objects && e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(e.into()),
            }
        }
        let written = git::inspect(
            root,
            &["hash-object", "-w", "--no-filters", "--stdin"],
            Some(&dir),
            Some(text),
        )
        .await?;
        ensure!(written == expected, CHANGED);
        let before = if self.merge_head.is_some() {
            ensure!(
                git::read(root, &["cat-file", "blob", oid]).await? == text,
                "The stored Git object differs from the saved result."
            );
            Some(resolution::listing(root, &dir).await?)
        } else {
            None
        };
        git::inspect(
            root,
            &["update-index", "--cacheinfo", &format!("100644,{oid},{name}")],
            Some(&dir),
            None,
        )
        .await?;
        if let Some(before) = before {
            let after = resolution::listing(root, &dir).await?;
            resolution::check_update(name, oid, &before, &after)?;
        }
        self.check_location(false)?;
        self.verify(name)?;
        let data = bytes(&index, git::LIMIT)?;
        let mut prepared = tempfile::NamedTempFile::new_in(&self.tree.common)?;
        prepared.write_all(&data)?;
        prepared
            .as_file()
            .set_permissions(fs::metadata(self.tree.common.join("index"))?.permissions())?;
        prepared.as_file().sync_all()?;
        Ok(Prepared {
            file: prepared,
            digest: Sha256::digest(data).into(),
            staged: oid != head_oid,
            unstaged: Sha256::digest(text)[..] != self.clean,
        })
    }

    pub(super) fn commit(&self, name: &str, prepared: Prepared) -> Result<()> {
        self.install(name, prepared, || Ok(()))
    }

    fn install(
        &self,
        name: &str,
        prepared: Prepared,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        use vsr_workspace::{coordination_lock_path, FileLockGuard};
        self.check_location(false)?;
        let _file =
            FileLockGuard::try_lock_exclusive(&coordination_lock_path(&self.tree.root.join(name)))?;
        let path = self.tree.common.join("index.lock");
        let file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .context("Another Git operation owns the index.")?;
        let lock = Lock { path, file };
        let file = prepared.file;
        let data = bytes(file.path(), git::LIMIT)?;
        crate::file_access::verify_file(file.path(), &file.as_file().metadata()?, file.as_file())?;
        ensure!(Sha256::digest(data)[..] == prepared.digest, CHANGED);
        self.verify(name)?;
        check()?;
        self.check_location(true)?;
        lock.check()?;
        file.persist(self.tree.common.join("index"))?;
        Ok(())
    }
}

struct Lock {
    path: PathBuf,
    file: fs::File,
}

impl Lock {
    fn check(&self) -> Result<()> {
        crate::file_access::verify_file(&self.path, &self.file.metadata()?, &self.file)
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        if self.check().is_ok() {
            let _ = fs::remove_file(&self.path);
        }
    }
}
