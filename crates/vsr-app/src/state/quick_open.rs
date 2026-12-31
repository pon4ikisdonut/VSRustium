//! One immutable file index and at most one visible ranking per window.
//! Only the final matches cross the worker boundary. Tabs are drawn live.
use super::VsrAppState;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio::sync::oneshot;
use vsr_workspace::search::{fuzzy_filter_files_iter_by, FuzzyFileMatch};

const LIMIT: usize = 100;
const WORKER_THRESHOLD: usize = 4096;

// Keep the ordered paths and labels the user actually saw. A root reorder
// or rename need not replace the file index or the workspace generation.
#[derive(Debug)]
struct Roots {
    session: Weak<()>,
    workspace: Option<PathBuf>,
    folders: Vec<(PathBuf, String)>,
    fallback: bool,
}

#[derive(Clone, Debug)]
pub struct RootPicker(Arc<Roots>);

impl PartialEq for RootPicker {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for RootPicker {}

impl super::Overlay {
    pub(crate) fn root_picker(&self) -> Option<&RootPicker> {
        match self {
            Self::QuickOpenRoots(picker) => Some(picker),
            Self::QuickOpenFolder(scope) => scope.picker.as_ref(),
            _ => None,
        }
    }
}

impl RootPicker {
    pub(crate) fn new(state: &VsrAppState) -> Self {
        let mut folders = state.folders.clone();
        if folders.is_empty() {
            if let Some(path) = &state.workspace_root {
                let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
                folders.push((path.clone(), name.into_owned()));
            }
        }
        Self(Arc::new(Roots {
            session: state.git.session(),
            workspace: state.workspace_id().cloned(),
            folders,
            fallback: state.folders.is_empty(),
        }))
    }

    pub(crate) fn valid(&self, state: &VsrAppState) -> bool {
        state.git.valid(&self.0.session)
            && self.0.workspace.as_ref() == state.workspace_id()
            && if self.0.fallback {
                state.folders.is_empty()
                    && state.workspace_root.as_ref() == self.0.folders.first().map(|(dir, _)| dir)
            } else {
                self.0.folders == state.folders
            }
    }

    pub(crate) fn folders(&self) -> &[(PathBuf, String)] {
        &self.0.folders
    }

    pub(crate) fn scope(&self, index: usize) -> FolderScope {
        let dir = self.0.folders[index].0.clone();
        FolderScope { origin: dir.clone(), dir, picker: Some(self.clone()) }
    }
}

/// A split-pane breadcrumb refers to its own file, even if the other pane has focus.
/// Keep its directory so right-arrow can retrace the same path after stepping up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderScope {
    pub(crate) dir: PathBuf,
    origin: PathBuf,
    pub(crate) picker: Option<RootPicker>,
}

pub(crate) fn tab_root<'a>(state: &'a VsrAppState, path: &Path) -> Option<&'a Path> {
    state
        .folders
        .iter()
        .map(|(root, _)| root.as_path())
        .chain(state.workspace_root.as_deref())
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
}

impl FolderScope {
    pub(crate) fn for_file(state: &VsrAppState, file: &Path, dir: &Path) -> Option<Self> {
        let origin = file.parent()?;
        let root = tab_root(state, file)?;
        (dir.starts_with(root) && origin.starts_with(dir)).then(|| Self {
            dir: dir.to_owned(),
            origin: origin.to_owned(),
            picker: None,
        })
    }

    pub(crate) fn step(&self, state: &VsrAppState, forward: bool) -> Option<Self> {
        let root = tab_root(state, &self.origin)?;
        if !self.dir.starts_with(root) {
            return None;
        }
        let dir = if forward {
            let next = self.origin.strip_prefix(&self.dir).ok()?.iter().next()?;
            self.dir.join(next)
        } else {
            self.dir.parent().filter(|dir| dir.starts_with(root))?.to_owned()
        };
        Some(Self { dir, ..self.clone() })
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Paths {
    root: PathBuf,
    names: HashMap<PathBuf, String>,
}

impl Paths {
    pub(crate) fn new(state: &VsrAppState) -> Self {
        let names = if state.folders.len() > 1 {
            state.folders.iter().cloned().collect()
        } else {
            HashMap::new()
        };
        Self { root: state.workspace_root.clone().unwrap_or_default(), names }
    }

    pub(crate) fn display(&self, path: &Path) -> String {
        if !self.names.is_empty() {
            for parent in path.ancestors() {
                if let Some(name) = self.names.get(parent) {
                    if parent == path {
                        return name.clone();
                    }
                    let rel = path.strip_prefix(parent).unwrap_or(path);
                    return format!("{name}/{}", rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        path.strip_prefix(&self.root).unwrap_or(path).to_string_lossy().replace('\\', "/")
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Query {
    pub paths: Paths,
    pub open: HashSet<PathBuf>,
    pub scope: Option<PathBuf>,
    pub needle: String,
}

type Hits = Arc<Vec<FuzzyFileMatch>>;

impl Query {
    fn run(&self, index: &[PathBuf], cancelled: impl Fn() -> bool) -> Hits {
        // On an empty field keep the initial index order as the candidate
        // window. Both scope and duplicates must be resolved before the cut.
        let count = if self.needle.is_empty() { LIMIT } else { usize::MAX };
        let paths = index
            .iter()
            .map(PathBuf::as_path)
            .take_while(|_| !cancelled())
            .filter(|path| self.scope.as_ref().is_none_or(|dir| path.starts_with(dir)))
            .filter(|path| !self.open.contains(*path))
            .take(count);
        Arc::new(fuzzy_filter_files_iter_by(paths, &self.needle, LIMIT, |p| self.paths.display(p)))
    }
}

enum Ranking {
    Waiting(oneshot::Receiver<Hits>),
    Ready(Hits),
}

struct Lookup {
    source: Weak<Vec<PathBuf>>,
    query: Arc<Query>,
    result: Ranking,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OpenTarget {
    Active,
    Beside,
}

#[derive(Default)]
pub(crate) struct Cache {
    lookup: RefCell<Option<Lookup>>,
    deferred_enter: Cell<Option<OpenTarget>>,
}

impl Cache {
    pub(crate) fn clear(&self) {
        self.lookup.borrow_mut().take();
        self.deferred_enter.set(None);
    }

    // A fast Enter belongs to this query only. A later edit, replacement
    // index, folder change or cancelled picker must revoke it.
    pub(crate) fn submit(
        &self,
        pressed: Option<OpenTarget>,
        waiting: bool,
        reset: bool,
    ) -> Option<OpenTarget> {
        let deferred = self.deferred_enter.take().filter(|_| !reset);
        let target = pressed.or(deferred);
        if waiting {
            self.deferred_enter.set(target);
            return None;
        }
        target
    }

    pub(crate) fn rank(
        &self,
        state: &VsrAppState,
        query: Query,
    ) -> Result<Option<Hits>, &'static str> {
        let index = &state.file_index;
        let source = Arc::downgrade(index);
        let mut slot = self.lookup.borrow_mut();
        if !slot.as_ref().is_some_and(|last| last.source.ptr_eq(&source) && *last.query == query) {
            // Dropping the receiver also cancels a running or queued scan.
            slot.take();
            self.deferred_enter.set(None);
            let query = Arc::new(query);
            let background = index.len() >= WORKER_THRESHOLD
                && (query.scope.is_some() || !query.needle.is_empty());
            let result = if background {
                let (tx, rx) = oneshot::channel();
                let repaint = state.repaint_cb.clone();
                let index = index.clone();
                let job = query.clone();
                state.runtime.spawn_blocking(move || {
                    let hits = job.run(&index, || tx.is_closed());
                    if tx.send(hits).is_ok() {
                        if let Some(wake) = repaint {
                            wake();
                        }
                    }
                });
                Ranking::Waiting(rx)
            } else {
                Ranking::Ready(query.run(index, || false))
            };
            *slot = Some(Lookup { source, query, result });
        }
        let entry = slot.as_mut().expect("installed above");
        match &mut entry.result {
            Ranking::Ready(hits) => Ok(Some(hits.clone())),
            Ranking::Waiting(rx) => match rx.try_recv() {
                Ok(hits) => {
                    entry.result = Ranking::Ready(hits.clone());
                    Ok(Some(hits))
                }
                Err(oneshot::error::TryRecvError::Empty) => Ok(None),
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.deferred_enter.set(None);
                    Err("File search stopped. Edit the search to try again.")
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    fn query(state: &VsrAppState, needle: &str) -> Query {
        Query { paths: Paths::new(state), open: HashSet::new(), scope: None, needle: needle.into() }
    }

    #[test]
    fn completed_ranking_is_reused_and_tracks_sources_roots_and_open_files() {
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        let left = PathBuf::from("a");
        let right = PathBuf::from("b");
        state.folders = vec![(left.clone(), "Left".into()), (right.clone(), "Right".into())];
        state.file_index = vec![left.join("main.rs"), right.join("main.rs")].into();
        let search =
            |state: &VsrAppState, args| state.file_ranking.rank(state, args).unwrap().unwrap();
        let first = search(&state, query(&state, "main"));
        let same = search(&state, query(&state, "main"));
        assert!(Arc::ptr_eq(&first, &same));
        assert_eq!(first.len(), 2);
        state.folders[1].1 = "Two".into();
        let renamed = search(&state, query(&state, "main"));
        assert_eq!(renamed[0].relative_path, "Two/main.rs");
        let mut limited = query(&state, "main");
        limited.scope = Some(left.clone());
        assert_eq!(search(&state, limited)[0].path, left.join("main.rs"));
        let mut other = query(&state, "main");
        other.open.insert(left.join("main.rs"));
        let hits = search(&state, other);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, right.join("main.rs"));
        state.file_index = vec![right.join("one.rs"), left.join("two.rs")].into();
        assert!(search(&state, query(&state, "main")).is_empty());
    }

    #[test]
    fn filters_precede_the_result_cap_including_for_an_empty_field() {
        let left = PathBuf::from("a/src");
        let right = PathBuf::from("b/src");
        let mut files: Vec<_> = (0..200).map(|i| left.join(format!("data{i}"))).collect();
        files.extend((0..180).map(|i| right.join(format!("data{i}"))));
        let mut args = Query {
            paths: Paths { root: PathBuf::new(), names: HashMap::new() },
            open: files[200..250].iter().cloned().collect(),
            scope: Some(right.clone()),
            needle: String::new(),
        };
        for filter in ["", "data"] {
            args.needle = filter.into();
            let hits = args.run(&files, || false);
            assert_eq!(hits.len(), LIMIT);
            assert!(hits
                .iter()
                .all(|h| h.path.starts_with(&right) && !args.open.contains(&h.path)));
        }
    }

    #[test]
    fn fast_enter_cannot_follow_a_stale_worker_index_or_closed_picker() {
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        let mut index: Vec<_> =
            (0..WORKER_THRESHOLD).map(|i| PathBuf::from(format!("prefix-{i}.rs"))).collect();
        index.push(PathBuf::from("file.rs"));
        state.file_index = index.into();
        let (wake, ready) = mpsc::channel();
        state.set_repaint_callback(Arc::new(move || {
            let _ = wake.send(());
        }));
        let cache = &state.file_ranking;
        // Defer Enter for the same query and let the worker wake a quiet window.
        let mut hits = cache.rank(&state, query(&state, "file.rs")).unwrap();
        let side = Some(OpenTarget::Beside);
        let immediate = cache.submit(side, hits.is_none(), true);
        ready.recv_timeout(Duration::from_secs(10)).unwrap();
        if hits.is_none() {
            hits = cache.rank(&state, query(&state, "file.rs")).unwrap();
            assert!(immediate.is_none());
            assert_eq!(cache.submit(None, hits.is_none(), false), side);
        } else {
            assert_eq!(immediate, side);
        }
        assert_eq!(hits.unwrap()[0].path, Path::new("file.rs"));
        assert_eq!(cache.submit(None, false, false), None);

        assert_eq!(cache.submit(side, true, false), None);
        let _ = cache.rank(&state, query(&state, "prefix")).unwrap();
        assert_eq!(cache.submit(None, false, false), None);
        assert_eq!(cache.submit(side, true, false), None);
        state.file_index = vec![PathBuf::from("replacement")].into();
        let hits = cache.rank(&state, query(&state, "prefix")).unwrap().unwrap();
        assert!(hits.is_empty());
        assert_eq!(cache.submit(None, false, false), None);
        assert_eq!(cache.submit(side, true, false), None);
        cache.clear();
        assert_eq!(cache.submit(None, false, false), None);
        assert_eq!(cache.submit(side, true, false), None);
        assert_eq!(cache.submit(None, false, true), None);
        assert_eq!(cache.submit(side, true, false), None);
        assert_eq!(cache.submit(Some(OpenTarget::Active), false, false), Some(OpenTarget::Active));
    }
}
