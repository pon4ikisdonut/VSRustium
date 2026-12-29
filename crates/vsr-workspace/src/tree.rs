use crate::error::{Result, WorkspaceError};
use crate::glob::GlobFilter;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// A single file or directory node in the lazy File Explorer tree.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileNode {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub children_loaded: bool,
    pub expanded: bool,
    pub children: Vec<FileNode>,
}

/// Flattened representation of a visible explorer row suitable for virtualized UI rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleTreeRow {
    pub depth: usize,
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub expanded: bool,
    pub children_loaded: bool,
}

/// Lazy, VS Code-style sorted File Explorer tree.
///
/// Directories are always sorted before files, case-insensitively (with exact name tie-breaker).
/// Entries matching the configured `files.exclude` [`GlobFilter`] are omitted.
#[derive(Debug, Clone)]
pub struct FileTree {
    root: FileNode,
    exclude: GlobFilter,
    folder_excludes: BTreeMap<PathBuf, GlobFilter>,
    show_hidden: bool,
}

impl FileTree {
    /// Build a new tree rooted at `root_path`, lazily loading only its direct children.
    pub fn new(root_path: impl Into<PathBuf>, exclude_patterns: &[String]) -> Result<Self> {
        let root_path = root_path.into();
        if !root_path.is_dir() {
            return Err(WorkspaceError::NotADirectory(root_path));
        }
        let exclude = GlobFilter::from_patterns(exclude_patterns, false)?;
        Self::with_filter(root_path, exclude, true)
    }

    /// Build a new tree with a precompiled [`GlobFilter`] and hidden-file visibility toggle.
    pub fn with_filter(
        root_path: impl Into<PathBuf>,
        exclude: GlobFilter,
        show_hidden: bool,
    ) -> Result<Self> {
        let root_path = root_path.into();
        if !root_path.is_dir() {
            return Err(WorkspaceError::NotADirectory(root_path));
        }
        let name = root_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root_path.to_string_lossy().into_owned());

        let mut root = FileNode {
            path: root_path.clone(),
            name,
            is_dir: true,
            is_hidden: false,
            children_loaded: false,
            expanded: true,
            children: Vec::new(),
        };
        let children = read_sorted_children(&root_path, &root_path, &exclude, show_hidden)?;
        root.children = children;
        root.children_loaded = true;

        Ok(Self { root, exclude, folder_excludes: BTreeMap::new(), show_hidden })
    }

    /// Render each named folder as a sibling under an invisible root.
    pub fn from_folders(folders: &[(PathBuf, String)], patterns: &[String]) -> Result<Self> {
        let mut children = Vec::new();
        for (path, name) in folders {
            let mut node = Self::new(path, patterns)?.root;
            node.name = name.clone();
            children.push(node);
        }
        let root = Self::workspace_node(children);
        Ok(Self {
            root,
            exclude: GlobFilter::from_patterns(patterns, false)?,
            folder_excludes: BTreeMap::new(),
            show_hidden: true,
        })
    }

    fn workspace_node(children: Vec<FileNode>) -> FileNode {
        FileNode {
            path: PathBuf::new(),
            name: "Workspace".into(),
            is_dir: true,
            is_hidden: false,
            children_loaded: true,
            expanded: true,
            children,
        }
    }

    /// Expose the original root as a named workspace row without losing loaded children.
    pub fn promote_to_workspace(&mut self) {
        if !self.root.path.as_os_str().is_empty() {
            let previous = std::mem::replace(&mut self.root, Self::workspace_node(Vec::new()));
            self.root.children.push(previous);
        }
    }

    /// Change only a workspace label. Never rename a directory on disk.
    pub fn label_folder(&mut self, path: &Path, label: &str) -> bool {
        if !self.root.path.as_os_str().is_empty() {
            return false;
        }
        let Some(node) = self.root.children.iter_mut().find(|node| node.path == path) else {
            return false;
        };
        node.name = label.to_owned();
        true
    }

    /// Reorder existing rows without discarding expanded descendants.
    pub fn move_workspace_folder(
        &mut self,
        expected: &[(PathBuf, String)],
        from: usize,
        to: usize,
    ) -> bool {
        let rows = &mut self.root.children;
        if !self.root.path.as_os_str().is_empty()
            || from >= rows.len()
            || to >= rows.len()
            || !rows.iter().map(|row| &row.path).eq(expected.iter().map(|(path, _)| path))
        {
            return false;
        }
        let moved = rows.remove(from);
        rows.insert(to, moved);
        true
    }

    fn folder_for(&self, path: &Path) -> PathBuf {
        if self.root.path.as_os_str().is_empty() {
            if let Some(node) = self.root.children.iter().find(|n| path.starts_with(&n.path)) {
                return node.path.clone();
            }
        }
        self.root.path.clone()
    }

    /// Return a reference to the root node.
    pub fn root(&self) -> &FileNode {
        &self.root
    }

    /// Return the workspace root path.
    pub fn root_path(&self) -> &Path {
        &self.root.path
    }

    /// Expand a directory node, lazily loading its children on first expansion.
    ///
    /// Returns `Ok(true)` if the node was found and expanded, `Ok(false)` otherwise.
    pub fn expand(&mut self, path: &Path) -> Result<bool> {
        let root_path = self.folder_for(path);
        let exclude = self.folder_excludes.get(&root_path).unwrap_or(&self.exclude);
        let show_hidden = self.show_hidden;

        let Some(node) = find_node_mut(&mut self.root, path) else {
            return Ok(false);
        };
        if !node.is_dir {
            return Ok(false);
        }
        if !node.children_loaded {
            node.children = read_sorted_children(&root_path, &node.path, exclude, show_hidden)?;
            node.children_loaded = true;
        }
        node.expanded = true;
        Ok(true)
    }

    /// Collapse a directory node without discarding its loaded children.
    pub fn collapse(&mut self, path: &Path) -> bool {
        let Some(node) = find_node_mut(&mut self.root, path) else {
            return false;
        };
        if !node.is_dir {
            return false;
        }
        node.expanded = false;
        true
    }

    /// Toggle expansion state of a directory node, lazily loading on first expand.
    ///
    /// Returns the new `expanded` state (`Ok(None)` if not found or not a directory).
    pub fn toggle_expand(&mut self, path: &Path) -> Result<Option<bool>> {
        let currently_expanded = match self.find_node(path) {
            Some(node) if node.is_dir => node.expanded,
            _ => return Ok(None),
        };
        if currently_expanded {
            self.collapse(path);
            Ok(Some(false))
        } else {
            self.expand(path)?;
            Ok(Some(true))
        }
    }

    /// Refresh a directory node (and its already-expanded descendants) while preserving expanded
    /// states.
    pub fn refresh_dir(&mut self, path: &Path) -> Result<()> {
        let expanded_paths = self.collect_expanded_paths();
        if self.root.path.as_os_str().is_empty()
            && (path.as_os_str().is_empty() || self.root.children.iter().any(|n| n.path == path))
        {
            let mut error = None;
            for child in &mut self.root.children {
                if let Err(e) = refresh_node_recursive(
                    child,
                    &child.path.clone(),
                    self.folder_excludes.get(&child.path).unwrap_or(&self.exclude),
                    self.show_hidden,
                    &expanded_paths,
                ) {
                    error = Some(e);
                }
            }
            return error.map_or(Ok(()), Err);
        }
        let root_path = self.folder_for(path);
        let exclude = self.folder_excludes.get(&root_path).unwrap_or(&self.exclude);
        let show_hidden = self.show_hidden;

        let Some(node) = find_node_mut(&mut self.root, path) else {
            return Err(WorkspaceError::NotFound(path.to_path_buf()));
        };
        if !node.is_dir {
            return Err(WorkspaceError::NotADirectory(path.to_path_buf()));
        }
        refresh_node_recursive(node, &root_path, exclude, show_hidden, &expanded_paths)?;
        Ok(())
    }

    /// Replace the active exclude patterns and refresh the tree while preserving expansion state.
    pub fn set_exclude_patterns(&mut self, patterns: &[String]) -> Result<()> {
        self.set_exclude_filter(GlobFilter::from_patterns(patterns, false)?)
    }

    /// Install a complete workspace filter before reapplying per-folder settings.
    pub fn set_exclude_filter(&mut self, filter: GlobFilter) -> Result<()> {
        self.exclude = filter;
        self.folder_excludes.clear();
        let root_path = self.root.path.clone();
        self.refresh_dir(&root_path)
    }

    /// Install complete per-folder overrides. Folders with no entry inherit the workspace filter.
    /// Refresh only changed branches. Settings retain the same identity across label changes.
    pub fn set_folder_excludes(&mut self, filters: BTreeMap<PathBuf, GlobFilter>) -> Result<()> {
        if self.folder_excludes.is_empty() && filters.is_empty() {
            return Ok(());
        }
        let before = std::mem::replace(&mut self.folder_excludes, filters);
        let expanded = self.collect_expanded_paths();
        let mut error = None;
        for child in &mut self.root.children {
            let old = before.get(&child.path).unwrap_or(&self.exclude);
            let new = self.folder_excludes.get(&child.path).unwrap_or(&self.exclude);
            if !old.same_rules(new) {
                if let Err(e) = refresh_node_recursive(
                    child,
                    &child.path.clone(),
                    new,
                    self.show_hidden,
                    &expanded,
                ) {
                    error = Some(e);
                }
            }
        }
        error.map_or(Ok(()), Err)
    }

    /// Toggle hidden-file visibility and refresh the tree.
    pub fn set_show_hidden(&mut self, show_hidden: bool) -> Result<()> {
        self.show_hidden = show_hidden;
        let root_path = self.root.path.clone();
        self.refresh_dir(&root_path)
    }

    /// Find a node by absolute path.
    pub fn find_node(&self, path: &Path) -> Option<&FileNode> {
        find_node_ref(&self.root, path)
    }

    /// Flatten all currently visible rows (excluding the root node itself) in display order.
    pub fn visible_rows(&self) -> Vec<VisibleTreeRow> {
        let mut rows = Vec::new();
        if self.root.expanded {
            for child in &self.root.children {
                collect_visible_rows(child, 0, &mut rows);
            }
        }
        rows
    }

    fn collect_expanded_paths(&self) -> HashSet<PathBuf> {
        let mut set = HashSet::new();
        collect_expanded(&self.root, &mut set);
        set
    }
}

fn collect_expanded(node: &FileNode, out: &mut HashSet<PathBuf>) {
    if node.is_dir && node.expanded {
        out.insert(node.path.clone());
        for child in &node.children {
            collect_expanded(child, out);
        }
    }
}

fn refresh_node_recursive(
    node: &mut FileNode,
    root_path: &Path,
    exclude: &GlobFilter,
    show_hidden: bool,
    expanded_paths: &HashSet<PathBuf>,
) -> Result<()> {
    node.children = read_sorted_children(root_path, &node.path, exclude, show_hidden)?;
    node.children_loaded = true;
    for child in &mut node.children {
        if child.is_dir && expanded_paths.contains(&child.path) {
            child.expanded = true;
            // Ignore transient disappearance of subdirectories during refresh.
            let _ = refresh_node_recursive(child, root_path, exclude, show_hidden, expanded_paths);
        }
    }
    Ok(())
}

fn read_sorted_children(
    root_path: &Path,
    dir: &Path,
    exclude: &GlobFilter,
    show_hidden: bool,
) -> Result<Vec<FileNode>> {
    let entries = fs::read_dir(dir)
        .map_err(|source| WorkspaceError::IoPath { path: dir.to_path_buf(), source })?;

    let mut nodes = Vec::new();
    let mut names = (!exclude.sibling_patterns().is_empty()).then(HashSet::new);
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy().into_owned();
        if let Some(all) = &mut names {
            all.insert(file_name);
        }
        let is_hidden = name.starts_with('.');

        if is_hidden && !show_hidden {
            continue;
        }

        let rel_path = path.strip_prefix(root_path).unwrap_or(&path);
        if exclude.is_excluded(rel_path) {
            continue;
        }

        let is_dir = entry
            .file_type()
            .map(|ft| {
                if ft.is_dir() {
                    true
                } else if ft.is_symlink() {
                    fs::metadata(&path).is_ok_and(|m| m.is_dir())
                } else {
                    false
                }
            })
            .unwrap_or(false);

        nodes.push(FileNode {
            path,
            name,
            is_dir,
            is_hidden,
            children_loaded: false,
            expanded: false,
            children: Vec::new(),
        });
    }

    // A hidden sibling still exists. Use the original listing so rendering
    // never performs one metadata lookup per matching row.
    if let Some(all) = names {
        nodes.retain(|node| {
            let path = node.path.strip_prefix(root_path).unwrap_or(&node.path);
            !exclude.sibling_matches(path, |name| all.contains(name))
        });
    }
    nodes.sort_by(compare_nodes);
    Ok(nodes)
}

/// VS Code sorting order: directories first, then case-insensitive name (exact tie-breaker).
pub fn compare_nodes(a: &FileNode, b: &FileNode) -> Ordering {
    match (a.is_dir, b.is_dir) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)),
    }
}

fn find_node_ref<'a>(node: &'a FileNode, target: &Path) -> Option<&'a FileNode> {
    if node.path == target {
        return Some(node);
    }
    if !node.is_dir || !target.starts_with(&node.path) {
        return None;
    }
    for child in &node.children {
        if let Some(found) = find_node_ref(child, target) {
            return Some(found);
        }
    }
    None
}

fn find_node_mut<'a>(node: &'a mut FileNode, target: &Path) -> Option<&'a mut FileNode> {
    if node.path == target {
        return Some(node);
    }
    if !node.is_dir || !target.starts_with(&node.path) {
        return None;
    }
    for child in &mut node.children {
        if let Some(found) = find_node_mut(child, target) {
            return Some(found);
        }
    }
    None
}

fn collect_visible_rows(node: &FileNode, depth: usize, out: &mut Vec<VisibleTreeRow>) {
    out.push(VisibleTreeRow {
        depth,
        path: node.path.clone(),
        name: node.name.clone(),
        is_dir: node.is_dir,
        is_hidden: node.is_hidden,
        expanded: node.expanded,
        children_loaded: node.children_loaded,
    });
    if node.is_dir && node.expanded {
        for child in &node.children {
            collect_visible_rows(child, depth + 1, out);
        }
    }
}

/// Propagate file-level Git status labels (e.g. `"!"`, `"M"`, `"D"`, `"A"`, `"R"`, `"U"`) up to
/// every enclosing directory strictly inside `root`.
///
/// Each item in `file_statuses` may be either relative to `root` or absolute underneath `root`.
/// Keys in the returned map are absolute directory paths under `root`, each mapped to the
/// highest-priority badge among its descendants (`!` conflicted > `M` modified > `D` deleted >
/// `A` added > `R`/`C`/`T` renamed/copied/type-changed > `U` untracked).
pub fn propagate_git_status_dirs<P, S>(
    root: &Path,
    file_statuses: &[(P, S)],
) -> BTreeMap<PathBuf, String>
where
    P: AsRef<Path>,
    S: AsRef<str>,
{
    let mut dir_badges: BTreeMap<PathBuf, String> = BTreeMap::new();

    for (raw_path, raw_badge) in file_statuses {
        let badge = raw_badge.as_ref().trim();
        if badge.is_empty() {
            continue;
        }
        let abs = if raw_path.as_ref().is_absolute() {
            raw_path.as_ref().to_path_buf()
        } else {
            root.join(raw_path.as_ref())
        };

        let mut cur = abs.parent();
        while let Some(dir) = cur {
            if dir == root || !dir.starts_with(root) {
                break;
            }
            dir_badges
                .entry(dir.to_path_buf())
                .and_modify(|existing| {
                    if git_badge_priority(badge) > git_badge_priority(existing) {
                        *existing = badge.to_owned();
                    }
                })
                .or_insert_with(|| badge.to_owned());
            cur = dir.parent();
        }
    }

    dir_badges
}

fn git_badge_priority(badge: &str) -> u8 {
    match badge {
        "!" => 6,
        "M" => 5,
        "D" => 4,
        "A" => 3,
        "R" | "C" | "T" => 2,
        "U" => 1,
        _ => 0,
    }
}
