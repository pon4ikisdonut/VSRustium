//! Workspace filesystem layer for VSRustium.
//!
//! Provides:
//! - Lazy, VS Code-sorted File Explorer tree with `globset` `files.exclude` matching
//! - Safe atomic file writes protected by OS file locks kept live for the entire critical section
//! - Parallel workspace content search and Quick Open file indexing (`ignore` + `rayon`)
//! - Debounced recursive filesystem watcher (`notify` + `tokio::sync::mpsc`)
//! - Persistent recent workspaces / bookmarks stored as JSON via `vsr-core::AppPaths`

pub mod error;
pub mod glob;
pub mod lock;
pub mod recent;
pub mod search;
pub mod snapshot;
pub mod task_matcher;
pub mod tree;
pub mod watcher;

pub use error::{Result, WorkspaceError};
pub use glob::GlobFilter;
pub use lock::{
    atomic_write, coordination_lock_path, create_dir, create_file, delete_entry, read_file_locked,
    read_modify_write_locked, rename_entry, DeleteConfirmation, EditorWrite, FileLockGuard,
};
pub use recent::{RecentChange, RecentEntry, RecentWorkspaces, DEFAULT_MAX_RECENT_WORKSPACES};
pub use search::{
    apply_workspace_replacements, apply_workspace_replacements_checked, fuzzy_filter_files,
    index_workspace_files, index_workspace_files_filtered, preview_replacements, search_workspace,
    search_workspace_replace_preview, CheckedReplaceApplySummary, FuzzyFileMatch,
    ReplaceApplySummary, ReplaceFileOutcome, ReplaceFileResult, ReplacePlan, ReplacePreview,
    SearchOptions, SearchResult, SearchSummary, DEFAULT_MAX_FILE_SIZE_BYTES,
    DEFAULT_MAX_SEARCH_RESULTS,
};
pub use snapshot::{check_external_modification, ExternalChangeStatus, FileSnapshot};
pub use tree::{compare_nodes, propagate_git_status_dirs, FileNode, FileTree, VisibleTreeRow};
pub use watcher::{
    should_ignore_watch_path, WatchEvent, WatchEventKind, WorkspaceWatcher, WorkspaceWatcherHandle,
};
