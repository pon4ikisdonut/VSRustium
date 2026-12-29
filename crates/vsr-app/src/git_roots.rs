//! Source control selection is explicit. Explorer, history and gutter decorations
//! always use the repository that owns the file, including inactive repositories.

use crate::state::{AsyncMessage, VsrAppState};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio::sync::Semaphore;
use vsr_git::{BranchInfo, GitFileState, GitStatus};

pub mod branch;
pub mod hunk;
pub mod stash;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub struct Snapshot {
    pub status: GitStatus,
    pub branches: Vec<BranchInfo>,
    files: HashMap<String, GitFileState>,
    directories: BTreeMap<PathBuf, String>,
}

impl Snapshot {
    async fn read(root: &Path) -> Result<Self, String> {
        let status = vsr_git::status(root).await.map_err(|e| e.to_string())?;
        let branches = vsr_git::branches(root).await.unwrap_or_default();
        let files = status
            .untracked
            .iter()
            .chain(&status.staged)
            .chain(&status.unstaged)
            .chain(&status.conflicted)
            .map(|item| (item.path.clone(), item.state))
            .collect::<HashMap<_, _>>();
        let mut snapshot = Self { status, branches, files, directories: BTreeMap::new() };
        snapshot.rebuild_directories(root);
        Ok(snapshot)
    }

    fn rebuild_directories(&mut self, root: &Path) {
        let pairs =
            self.files.iter().map(|(path, state)| (path, state.short_label())).collect::<Vec<_>>();
        self.directories = vsr_workspace::propagate_git_status_dirs(root, &pairs);
    }

    fn apply_hunk(&mut self, path: &str, change: HunkStatus) {
        let status = &mut self.status;
        // A hunk commit only supports regular, tracked, unconflicted files.
        status.untracked.retain(|entry| entry.path != path);
        status.conflicted.retain(|entry| entry.path != path);
        for (bucket, changed) in
            [(&mut status.staged, change.staged), (&mut status.unstaged, change.unstaged)]
        {
            bucket.retain(|entry| entry.path != path);
            if changed {
                let at = bucket.partition_point(|entry| entry.path.as_str() < path);
                bucket.insert(
                    at,
                    vsr_git::GitFileChange {
                        path: path.to_owned(),
                        orig_path: None,
                        state: GitFileState::Modified,
                    },
                );
            }
        }
        if change.staged || change.unstaged {
            self.files.insert(path.to_owned(), GitFileState::Modified);
        } else {
            self.files.remove(path);
        }
    }
}

#[derive(Clone, Copy)]
struct HunkStatus {
    staged: bool,
    unstaged: bool,
}

#[derive(Default)]
pub struct Repository {
    pub root: Option<PathBuf>,
    pub label: String,
    pub snapshot: Snapshot,
    pub commit_message: String,
    pub amend: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub(crate) stash: stash::Panel,
    pub(crate) branch: branch::Draft,
    pub(crate) mutation: Arc<tokio::sync::Mutex<()>>,
    order: usize,
    refresh_pending: bool,
    // At most one status read per repository can be in flight. Its answer
    // may predate a hunk write, even if the answer reaches the UI later.
    hunks_during_refresh: BTreeMap<String, HunkStatus>,
}

impl Repository {
    fn record_hunk(&mut self, root: &Path, path: &str, staged: bool, unstaged: bool) {
        let change = HunkStatus { staged, unstaged };
        self.snapshot.apply_hunk(path, change);
        self.snapshot.rebuild_directories(root);
        if self.busy {
            self.hunks_during_refresh.insert(path.to_owned(), change);
        }
    }

    pub fn changes(&self) -> usize {
        self.snapshot.status.total_changes()
    }

    fn badge(&self, path: &Path, is_dir: bool) -> Option<&str> {
        if is_dir {
            return self.snapshot.directories.get(path).map(String::as_str);
        }
        let key = path.strip_prefix(self.root.as_ref()?).ok()?.to_string_lossy();
        #[cfg(windows)]
        let key = key.replace('\\', "/");
        self.snapshot.files.get(&*key).map(|state| state.short_label())
    }
}

pub struct WorkspaceGit {
    pub current: Repository,
    others: Vec<Repository>,
    pub discovering: bool,
    session: Arc<()>,
    limit: Arc<Semaphore>,
}

impl Default for WorkspaceGit {
    fn default() -> Self {
        Self {
            current: Repository::default(),
            others: Vec::new(),
            discovering: false,
            session: Arc::new(()),
            limit: Arc::new(Semaphore::new(4)),
        }
    }
}

impl WorkspaceGit {
    pub(crate) fn session(&self) -> Weak<()> {
        Arc::downgrade(&self.session)
    }

    pub(crate) fn valid(&self, session: &Weak<()>) -> bool {
        session.ptr_eq(&self.session())
    }

    fn all(&self) -> impl Iterator<Item = &Repository> {
        std::iter::once(&self.current).chain(&self.others).filter(|r| r.root.is_some())
    }

    pub fn multiple(&self) -> bool {
        !self.others.is_empty()
    }

    pub fn ordered(&self) -> Vec<&Repository> {
        let mut rows: Vec<_> = self.all().collect();
        rows.sort_unstable_by_key(|r| r.order);
        rows
    }

    pub fn changes(&self) -> usize {
        self.all().map(Repository::changes).sum()
    }

    pub fn for_path(&self, path: &Path) -> Option<(&PathBuf, &Repository)> {
        self.all()
            .filter_map(|r| Some((r.root.as_ref()?, r)))
            .filter(|(root, _)| path.starts_with(root))
            .max_by_key(|(root, _)| root.as_os_str().len())
    }

    pub fn badge(&self, path: &Path, is_dir: bool) -> Option<&str> {
        self.for_path(path)?.1.badge(path, is_dir)
    }

    pub fn select(&mut self, root: &Path) -> bool {
        let Some(other) = self.others.iter_mut().find(|r| r.root.as_deref() == Some(root)) else {
            return false;
        };
        self.current.stash.leave();
        self.current.branch.leave();
        std::mem::swap(&mut self.current, other);
        true
    }

    /// A completed commit must not clear the draft being typed in the meantime.
    pub(crate) fn commit_completed(&mut self, root: &Path, submitted: &str) {
        if let Some(repo) = std::iter::once(&mut self.current)
            .chain(&mut self.others)
            .find(|r| r.root.as_deref() == Some(root) && r.commit_message.trim() == submitted)
        {
            repo.commit_message.clear();
            repo.amend = false;
        }
    }

    /// Apply the current labels and ordering even to a discovery that started
    /// before a move. A shared repository follows its first folder and keeps
    /// its own label. Never change which repository owns a pending operation.
    pub(crate) fn update_labels(&mut self, folders: &[(PathBuf, String)]) {
        let mut positions = HashMap::new();
        for (index, (path, label)) in folders.iter().enumerate() {
            if let Some((root, _)) = self.for_path(path) {
                positions
                    .entry(root.clone())
                    .and_modify(|(_, label)| *label = None)
                    .or_insert((index, Some(label)));
            }
        }
        for repo in std::iter::once(&mut self.current).chain(&mut self.others) {
            let Some(root) = repo.root.as_ref() else { continue };
            if let Some(&(order, label)) = positions.get(root) {
                repo.order = order;
                if let Some(label) = label {
                    repo.label.clone_from(label);
                }
            }
        }
    }

    fn reconcile(&mut self, roots: Vec<(PathBuf, String)>) {
        let previous = self.current.root.clone();
        let mut old = std::mem::take(&mut self.others);
        old.push(std::mem::take(&mut self.current));
        for (order, (root, label)) in roots.into_iter().enumerate() {
            let mut repo = old
                .iter()
                .position(|r| r.root.as_ref() == Some(&root))
                .map(|i| old.swap_remove(i))
                .unwrap_or_default();
            repo.order = order;
            repo.label = label;
            repo.root = Some(root);
            if order == 0 {
                self.current = repo;
            } else {
                self.others.push(repo);
            }
        }
        if let Some(path) = previous {
            self.select(&path);
        }
    }

    fn begin_workspace(&mut self, roots: &[PathBuf]) {
        self.session = Arc::new(());
        self.discovering = false;
        // Keep drafts while adding or removing folders, but never let operations
        // target a repository from a workspace that is no longer open.
        let retained = self
            .all()
            .filter_map(|repo| {
                let path = repo.root.as_ref()?;
                roots
                    .iter()
                    .any(|folder| folder.starts_with(path))
                    .then(|| (path.clone(), repo.label.clone()))
            })
            .collect();
        self.reconcile(retained);
        for repo in std::iter::once(&mut self.current).chain(&mut self.others) {
            repo.busy = false;
            repo.refresh_pending = false;
            repo.hunks_during_refresh.clear();
            repo.branch.leave();
            let message = std::mem::take(&mut repo.stash.message);
            repo.stash = stash::Panel::default();
            repo.stash.message = message;
        }
    }
}

impl VsrAppState {
    pub(crate) fn reset_git_workspace(&mut self) {
        self.git.begin_workspace(&self.roots());
        self.git_blame_cache.clear();
        self.spawn_git_discover();
    }

    /// Probe each workspace folder, deduplicating siblings in one worktree.
    pub fn spawn_git_discover(&mut self) {
        if self.git.discovering {
            return;
        }
        self.git.discovering = true;
        let folders = if self.folders.is_empty() {
            self.roots().into_iter().map(|path| (path, String::new())).collect()
        } else {
            self.folders.clone()
        };
        let session = self.git.session();
        let tx = self.async_tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let mut roots = Vec::<(PathBuf, String)>::new();
            for (folder, name) in folders {
                if session.strong_count() == 0 {
                    return;
                }
                let Some(repo) = vsr_git::discover_repo(&folder).await else { continue };
                let Ok(repo) = tokio::fs::canonicalize(repo).await else { continue };
                if !folder.starts_with(&repo) {
                    continue;
                }
                let basename =
                    || repo.file_name().unwrap_or(repo.as_os_str()).to_string_lossy().into_owned();
                if let Some((_, label)) = roots.iter_mut().find(|(path, _)| *path == repo) {
                    *label = basename();
                } else {
                    let label = if name.is_empty() { basename() } else { name };
                    roots.push((repo, label));
                }
            }
            let _ = tx.send(AsyncMessage::GitDiscovered { session, roots });
            if let Some(cb) = repaint {
                cb();
            }
        });
    }

    pub(crate) fn git_discovered(&mut self, session: Weak<()>, roots: Vec<(PathBuf, String)>) {
        if !self.git.valid(&session) {
            return;
        }
        self.git.discovering = false;
        self.git.reconcile(roots);
        self.git.update_labels(&self.folders);
        self.spawn_git_status();
        for path in self.tabs.iter().filter_map(|tab| tab.file_path()) {
            self.spawn_git_gutter(path);
        }
    }

    /// Coalesce bursts from file watchers. A late reply cannot overwrite
    /// another repository, even when the user has selected it in the meantime.
    pub fn spawn_git_status(&mut self) {
        self.refresh_git(None);
    }

    pub(crate) fn refresh_git(&mut self, only: Option<&Path>) {
        let workspace = &mut self.git;
        let session = workspace.session();
        for repo in std::iter::once(&mut workspace.current).chain(&mut workspace.others) {
            let Some(root) = repo.root.as_ref() else { continue };
            if only.is_some_and(|path| path != root) {
                continue;
            }
            if repo.busy {
                repo.refresh_pending = true;
                continue;
            }
            repo.busy = true;
            let root = root.clone();
            let limit = workspace.limit.clone();
            let session = session.clone();
            let tx = self.async_tx.clone();
            let repaint = self.repaint_cb.clone();
            self.runtime.spawn(async move {
                let Ok(_permit) = limit.acquire().await else { return };
                if session.strong_count() == 0 {
                    return;
                }
                let result = Snapshot::read(&root).await.map(Box::new);
                let _ = tx.send(AsyncMessage::GitStatusReady { session, root, result });
                if let Some(cb) = repaint {
                    cb();
                }
            });
        }
    }

    pub(crate) fn git_status_ready(
        &mut self,
        session: Weak<()>,
        root: PathBuf,
        result: Result<Box<Snapshot>, String>,
    ) {
        if !self.git.valid(&session) {
            return;
        }
        let Some(repo) = std::iter::once(&mut self.git.current)
            .chain(&mut self.git.others)
            .find(|r| r.root.as_ref() == Some(&root))
        else {
            return;
        };
        repo.busy = false;
        let published = std::mem::take(&mut repo.hunks_during_refresh);
        match result {
            Ok(mut snapshot) => {
                // Preserve newer index decisions without discarding changes
                // elsewhere or triggering another scan of unrelated paths.
                if !published.is_empty() {
                    for (path, change) in published {
                        snapshot.apply_hunk(&path, change);
                    }
                    snapshot.rebuild_directories(&root);
                }
                repo.snapshot = *snapshot;
                repo.error = None;
            }
            Err(error) => repo.error = Some(error),
        }
        if std::mem::take(&mut repo.refresh_pending) {
            self.refresh_git(Some(&root));
        }
    }
}
