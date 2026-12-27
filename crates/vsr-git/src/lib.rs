//! Native async Git integration for VSRustium.
//!
//! Uses `tokio::process::Command` to call the user's installed `git` binary directly with
//! explicit argument lists (no shell invocation), preserving SSH/GPG/git config behavior while
//! staying non-blocking and free of heavy C dependencies.

pub mod error;
pub mod parse;
pub mod service;
pub mod types;

pub use error::{GitError, Result};
pub use parse::{
    compute_gutter_marks, parse_blame_porcelain, parse_branches_output, parse_hunk_header,
    parse_log_output, parse_status_porcelain_v2_z, parse_unified_diff,
};
pub use service::{
    amend_commit, blame, branches, checkout_branch, commit, create_branch, delete_branch,
    discard_changes, discover_repo, fetch, file_diff, line_gutter_diff, pull, push, recent_commits,
    show_file_at_ref, stage, stage_all, stash_pop, stash_push, status, unstage, unstage_all,
    GitService,
};
pub use types::{
    BlameLine, BranchInfo, CommitInfo, DiffHunk, DiffLine, DiffLineKind, FileDiff, GitFileChange,
    GitFileState, GitStatus, GutterMark, GutterMarkKind,
};
