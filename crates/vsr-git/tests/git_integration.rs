use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;
use vsr_git::{
    amend_commit, blame, branches, checkout_branch, commit, compute_gutter_marks, create_branch,
    delete_branch, discard_changes, discover_repo, fetch, file_diff, line_gutter_diff,
    parse_blame_porcelain, parse_branches_output, parse_log_output, parse_status_porcelain_v2_z,
    parse_unified_diff, pull, push, recent_commits, show_file_at_ref, stage, stage_all, stash_pop,
    stash_push, status, unstage, unstage_all, DiffLineKind, GitError, GitFileState, GitService,
    GutterMarkKind,
};

fn init_temp_repo() -> TempDir {
    let dir = tempfile::tempdir().expect("create temp dir");
    let run = |args: &[&str]| {
        let status =
            Command::new("git").current_dir(dir.path()).args(args).status().expect("run git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "-b", "main"]);
    run(&["config", "core.autocrlf", "false"]);
    run(&["config", "user.name", "VSR Test"]);
    run(&["config", "user.email", "test@vsrustium.dev"]);
    run(&["config", "commit.gpgsign", "false"]);
    dir
}

mod local_checkout {
    use super::*;

    fn git(root: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(root)
            .env("GIT_ALLOW_PROTOCOL", "")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.autocrlf=false",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "tag.gpgSign=false",
                "-c",
                "user.name=VSR Test",
                "-c",
                "user.email=test@vsrustium.dev",
            ])
            .args(args)
            .output()
            .expect("run local git");
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
    }

    fn record(root: &Path, text: &str) {
        fs::write(root.join("tracked.txt"), text).unwrap();
        git(root, &["add", "--", "tracked.txt"]);
        git(root, &["commit", "-m", "fixture"]);
    }

    #[tokio::test]
    async fn refuses_remote_guess_tags_symrefs_revision_syntax_and_name_normalization() {
        let repo = init_temp_repo();
        let root = repo.path();
        record(root, "first");
        git(root, &["switch", "-c", "topic"]);
        git(root, &["switch", "main"]);
        git(root, &["branch", "feature/nested"]);
        git(root, &["tag", "tag-only"]);
        git(root, &["symbolic-ref", "refs/heads/alias", "refs/heads/topic"]);
        git(root, &["remote", "add", "origin", "."]);
        git(root, &["update-ref", "refs/remotes/origin/absent", "HEAD"]);
        git(root, &["config", "checkout.defaultRemote", "origin"]);
        let oid = git(root, &["rev-parse", "HEAD"]);
        let refs = git(root, &["show-ref"]);
        fs::write(root.join("tracked.txt"), "keep").unwrap();
        for name in [
            "absent",
            "origin/absent",
            "tag-only",
            "alias",
            "feature",
            "feature/*",
            "topic ",
            " topic",
            "topic\u{a0}",
            "TOPIC",
            "refs/heads/topic",
            "heads/topic",
            "refs/tags/tag-only",
            "-",
            "--detach",
            "@",
            "@{-1}",
            "HEAD",
            "topic^0",
            &oid,
        ] {
            assert!(checkout_branch(root, name).await.is_err(), "{name:?}");
        }
        assert_eq!(git(root, &["symbolic-ref", "HEAD"]), "refs/heads/main");
        assert_eq!(git(root, &["show-ref"]), refs);
        assert_eq!(fs::read_to_string(root.join("tracked.txt")).unwrap(), "keep");
        // Never climb from a stale workspace root into its parent repository.
        fs::create_dir(root.join("child")).unwrap();
        assert!(checkout_branch(root.join("child"), "topic").await.is_err());
        assert_eq!(git(root, &["symbolic-ref", "HEAD"]), "refs/heads/main");
    }

    #[tokio::test]
    async fn exact_picker_name_beats_a_tag_and_preserves_compatible_edits_without_hooks() {
        let repo = init_temp_repo();
        let root = repo.path();
        let name = "feature/бета";
        fs::write(root.join("work.txt"), "base").unwrap();
        git(root, &["add", "--", "work.txt"]);
        record(root, "branch");
        let branch = git(root, &["rev-parse", "HEAD"]);
        git(root, &["branch", name]);
        record(root, "main");
        git(root, &["tag", name]);
        let list = branches(root).await.unwrap();
        let item = list
            .iter()
            .find(|row| row.last_commit_hash.as_deref() == Some(branch.as_str()))
            .unwrap();
        assert_eq!(item.name, name);

        fs::write(root.join("work.txt"), "index").unwrap();
        git(root, &["add", "--", "work.txt"]);
        fs::write(root.join("work.txt"), "working tree").unwrap();
        let hooks = root.join(".git/test-hooks");
        fs::create_dir(&hooks).unwrap();
        let hook = hooks.join("post-checkout");
        fs::write(&hook, "#!/bin/sh\necho ran >hook-ran\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
        git(root, &["config", "core.hooksPath", ".git/test-hooks"]);
        checkout_branch(root, &item.name).await.unwrap();
        assert_eq!(git(root, &["symbolic-ref", "HEAD"]), format!("refs/heads/{name}"));
        assert_eq!(git(root, &["rev-parse", "HEAD"]), branch);
        assert_eq!(fs::read_to_string(root.join("tracked.txt")).unwrap(), "branch");
        assert_eq!(git(root, &["show", ":work.txt"]), "index");
        assert_eq!(fs::read_to_string(root.join("work.txt")).unwrap(), "working tree");
        assert!(!root.join("hook-ran").exists());
    }

    #[tokio::test]
    async fn ignored_file_and_conflicting_edits_each_block_a_switch() {
        let repo = init_temp_repo();
        let root = repo.path();
        let local = root.join("local.cache");
        fs::write(&local, "branch").unwrap();
        git(root, &["add", "-f", "--", "local.cache"]);
        record(root, "branch");
        git(root, &["branch", "target"]);
        git(root, &["rm", "--", "local.cache"]);
        fs::write(root.join(".gitignore"), "local.cache\n").unwrap();
        git(root, &["add", "--", ".gitignore"]);
        record(root, "main");
        fs::write(&local, "ignored draft").unwrap();
        assert!(checkout_branch(root, "target").await.is_err());
        assert_eq!(fs::read_to_string(&local).unwrap(), "ignored draft");
        fs::remove_file(local).unwrap();
        for staged in [false, true] {
            fs::write(root.join("tracked.txt"), "conflict").unwrap();
            if staged {
                git(root, &["add", "--", "tracked.txt"]);
            }
            assert!(checkout_branch(root, "target").await.is_err());
            assert_eq!(git(root, &["symbolic-ref", "HEAD"]), "refs/heads/main");
            assert_eq!(
                git(root, &["show", ":tracked.txt"]),
                if staged { "conflict" } else { "main" }
            );
            assert_eq!(fs::read_to_string(root.join("tracked.txt")).unwrap(), "conflict");
            assert!(!root.join("local.cache").exists());
        }
    }

    #[tokio::test]
    async fn explicit_no_recursion_keeps_the_submodule_worktree_on_its_branch() {
        let repo = init_temp_repo();
        let root = repo.path();
        let child = root.join("child");
        git(root, &["init", "-b", "main", "child"]);
        record(&child, "old");
        fs::write(
            root.join(".gitmodules"),
            "[submodule \"child\"]\n path = child\n url = ./child\n",
        )
        .unwrap();
        git(root, &["add", "--", ".gitmodules", "child"]);
        record(root, "old gitlink");
        git(root, &["branch", "previous"]);
        record(&child, "new");
        git(root, &["add", "--", "child"]);
        record(root, "new gitlink");
        git(root, &["config", "submodule.child.active", "true"]);
        git(root, &["config", "submodule.recurse", "true"]);
        checkout_branch(root, "previous").await.unwrap();
        assert_eq!(git(root, &["symbolic-ref", "HEAD"]), "refs/heads/previous");
        assert_eq!(git(&child, &["symbolic-ref", "HEAD"]), "refs/heads/main");
        assert_eq!(fs::read_to_string(child.join("tracked.txt")).unwrap(), "new");
    }
}

#[test]
fn remote_branch_picker_uses_literal_utf8_names_and_skips_symbolic_refs() {
    let rows = parse_branches_output(
        concat!(
            "refs/remotes/team/feature/β\x1fremotes/team/feature/β\x1f \x1f\x1f\x1fabc\x1f\n",
            "refs/remotes/team/alias\x1fteam/alias\x1f \x1f\x1f\x1fabc\x1frefs/remotes/team/main\n",
        )
        .as_bytes(),
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "team/feature/β");
    assert!(rows[0].is_remote);
    assert!(
        parse_branches_output(b"refs/remotes/team/\xff\x1fteam/x\x1f \x1f\x1f\x1fabc\n").is_empty()
    );
}

#[test]
fn parse_porcelain_v2_z_handles_headers_spaces_unicode_renames_conflicts_untracked() {
    let mut raw = Vec::new();
    let entries: &[&str] = &[
        "# branch.oid 0123456789abcdef0123456789abcdef01234567",
        "# branch.head main",
        "# branch.upstream origin/main",
        "# branch.ab +3 -2",
        "1 MM N... 100644 100644 100644 aaaaaaa bbbbbbb src/my file.rs",
        "1 A. N... 000000 100644 100644 0000000 ccccccc docs/привіт світ.md",
        "2 R. N... 100644 100644 100644 ddddddd eeeeeee R100 new name.txt",
        "old name.txt",
        "u UU N... 100644 100644 100644 100644 aaa bbb ccc conflict file.rs",
        "? untracked folder/файл with spaces.rs",
        "! target/ignored.bin",
    ];
    for e in entries {
        raw.extend_from_slice(e.as_bytes());
        raw.push(0);
    }

    let st = parse_status_porcelain_v2_z(&raw).expect("parse status");
    assert_eq!(st.branch.as_deref(), Some("main"));
    assert_eq!(st.head_oid.as_deref(), Some("0123456789abcdef0123456789abcdef01234567"));
    assert_eq!(st.upstream.as_deref(), Some("origin/main"));
    assert_eq!(st.ahead, 3);
    assert_eq!(st.behind, 2);

    assert_eq!(st.staged.len(), 3);
    assert_eq!(st.staged[0].path, "src/my file.rs");
    assert_eq!(st.staged[0].state, GitFileState::Modified);
    assert_eq!(st.staged[1].path, "docs/привіт світ.md");
    assert_eq!(st.staged[1].state, GitFileState::Added);
    assert_eq!(st.staged[2].path, "new name.txt");
    assert_eq!(st.staged[2].orig_path.as_deref(), Some("old name.txt"));
    assert_eq!(st.staged[2].state, GitFileState::Renamed);

    assert_eq!(st.unstaged.len(), 1);
    assert_eq!(st.unstaged[0].path, "src/my file.rs");
    assert_eq!(st.unstaged[0].state, GitFileState::Modified);

    assert_eq!(st.conflicted.len(), 1);
    assert_eq!(st.conflicted[0].path, "conflict file.rs");
    assert_eq!(st.conflicted[0].state, GitFileState::Conflicted);

    assert_eq!(st.untracked.len(), 1);
    assert_eq!(st.untracked[0].path, "untracked folder/файл with spaces.rs");
    assert_eq!(st.untracked[0].state, GitFileState::Untracked);
    assert_eq!(st.total_changes(), 6);
    assert!(!st.is_clean());
}

#[test]
fn parse_porcelain_v2_z_detached_and_initial() {
    let raw = b"# branch.oid (initial)\0# branch.head (detached)\0";
    let st = parse_status_porcelain_v2_z(raw).expect("parse detached initial");
    assert!(st.branch.is_none());
    assert!(st.head_oid.is_none());
    assert!(st.is_clean());
}

#[test]
fn parse_porcelain_v2_z_non_utf8_path_lossy() {
    let mut raw = b"? dir/bad_\xff_name.txt".to_vec();
    raw.push(0);
    let st = parse_status_porcelain_v2_z(&raw).expect("lossy parse");
    assert_eq!(st.untracked.len(), 1);
    assert!(st.untracked[0].path.contains("bad_"));
    assert!(st.untracked[0].path.contains('\u{FFFD}'));
}

#[test]
fn parse_unified_diff_and_gutter_marks() {
    let diff_u0 = "\
diff --git a/demo.rs b/demo.rs
index 1111111..2222222 100644
--- a/demo.rs
+++ b/demo.rs
@@ -2,0 +3,2 @@ fn main() {
+let a = 1;
+let b = 2;
@@ -5 +7 @@ fn main() {
-let old = true;
+let new = false;
@@ -10,2 +11,0 @@ fn main() {
-dead_one();
-dead_two();
";
    let parsed = parse_unified_diff(diff_u0, "demo.rs", false);
    assert_eq!(parsed.hunks.len(), 3);
    assert_eq!(parsed.hunks[0].lines[0].kind, DiffLineKind::Added);
    assert_eq!(parsed.hunks[0].lines[0].new_line, Some(3));
    assert_eq!(parsed.hunks[1].lines[0].kind, DiffLineKind::Deleted);
    assert_eq!(parsed.hunks[1].lines[0].old_line, Some(5));
    assert_eq!(parsed.hunks[1].lines[1].kind, DiffLineKind::Added);
    assert_eq!(parsed.hunks[1].lines[1].new_line, Some(7));

    let marks = compute_gutter_marks(diff_u0);
    assert_eq!(marks.len(), 3);
    assert_eq!(marks[0].kind, GutterMarkKind::Added);
    assert_eq!((marks[0].start_line, marks[0].end_line), (3, 4));
    assert_eq!(marks[1].kind, GutterMarkKind::Modified);
    assert_eq!((marks[1].start_line, marks[1].end_line), (7, 7));
    assert_eq!(marks[2].kind, GutterMarkKind::Deleted);
    assert_eq!((marks[2].start_line, marks[2].end_line), (11, 11));
}

#[test]
fn diff_hunks_exclude_headers_for_the_next_file() {
    let raw = "\
diff --git a/demo.rs b/demo.rs
--- a/demo.rs
+++ /dev/null
@@ -1 +0,0 @@
-old
diff --git a/demo.rs b/demo.rs
--- /dev/null
+++ b/demo.rs
@@ -0,0 +1 @@
+new
";
    let parsed = parse_unified_diff(raw, "demo.rs", false);
    assert_eq!(parsed.hunks.len(), 2);
    assert_eq!(parsed.hunks[0].lines.len(), 1);
    assert_eq!(parsed.hunks[0].lines[0].content, "old");
    assert_eq!(parsed.hunks[1].lines.len(), 1);
    assert_eq!(parsed.hunks[1].lines[0].content, "new");
}

#[tokio::test]
async fn blame_on_unborn_head_is_empty() {
    let repo = init_temp_repo();
    let file = Path::new("pending.rs");
    fs::write(repo.path().join(file), "fn pending() {}\n").unwrap();
    stage(repo.path(), file).await.unwrap();
    assert!(blame(repo.path(), file).await.unwrap().is_empty());
}

#[cfg(windows)]
#[tokio::test]
async fn discard_nested_untracked_file_with_backslash() {
    let repo = init_temp_repo();
    let root = repo.path();
    let rel = Path::new(r"sub\new.rs");
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join(rel), "fn pending() {}\n").unwrap();
    discard_changes(root, rel).await.unwrap();
    assert!(!root.join(rel).exists());
}

#[test]
fn parse_log_and_branches_outputs() {
    let log_raw = b"abcdef1234567890\x1fabcdef1\x1fAlice\x1falice@example.com\x1f1700000000\x1ffeat: add parser | unicode \xf0\x9f\x9a\x80\x1e\n";
    let commits = parse_log_output(log_raw);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].short_hash, "abcdef1");
    assert_eq!(commits[0].author_name, "Alice");
    assert_eq!(commits[0].timestamp, 1_700_000_000);
    assert!(commits[0].subject.contains("add parser"));

    let br_raw = b"refs/heads/main\x1fmain\x1f*\x1forigin/main\x1f[ahead 2, behind 1]\x1fabc1234\nrefs/remotes/origin/HEAD\x1forigin\x1f \x1f\x1f\x1fabc1234\nrefs/remotes/origin/main\x1forigin/main\x1f \x1f\x1f\x1fdef5678\n";
    let brs = parse_branches_output(br_raw);
    assert_eq!(brs.len(), 2);
    assert!(brs[0].is_current);
    assert!(!brs[0].is_remote);
    assert_eq!(brs[0].ahead, 2);
    assert_eq!(brs[0].behind, 1);
    assert!(brs[1].is_remote);
    assert_eq!(brs[1].name, "origin/main");
}

#[tokio::test]
async fn end_to_end_git_repo_workflow() {
    let repo = init_temp_repo();
    let root = repo.path();

    // Subdir discovery
    let nested = root.join("src").join("nested");
    fs::create_dir_all(&nested).expect("mkdir");
    let discovered = discover_repo(&nested).await.expect("discover repo");
    assert_eq!(
        fs::canonicalize(&discovered).expect("canon"),
        fs::canonicalize(root).expect("canon root")
    );

    // Non-repo returns None / NotARepository
    let non_repo = tempfile::tempdir().expect("non repo");
    assert!(discover_repo(non_repo.path()).await.is_none());
    let err = status(non_repo.path()).await.expect_err("expected error");
    assert!(matches!(err, GitError::NotARepository(_)));

    // Missing git binary returns GitNotFound
    let missing_svc = GitService::with_binary("definitely-not-a-real-git-binary-vsr");
    let err = missing_svc.status(root).await.expect_err("missing git binary");
    assert!(matches!(err, GitError::GitNotFound));

    // Create initial file including spaces
    let file_rel = Path::new("src/hello world.txt");
    let file_abs = root.join(file_rel);
    fs::write(&file_abs, "line 1\nline 2\nline 3\nline 4\nline 5\n").expect("write");

    let st = status(root).await.expect("status");
    assert_eq!(st.untracked.len(), 1);
    assert_eq!(st.untracked[0].path, "src/hello world.txt");

    // Stage & unstage on unborn branch
    stage(root, file_rel).await.expect("stage");
    let st = status(root).await.expect("status staged");
    assert_eq!(st.staged.len(), 1);
    assert!(st.untracked.is_empty());

    unstage(root, file_rel).await.expect("unstage");
    let st = status(root).await.expect("status unstaged");
    assert!(st.staged.is_empty());
    assert_eq!(st.untracked.len(), 1);

    // Stage all & commit
    stage_all(root).await.expect("stage all");
    let empty_err = commit(root, "   ").await.expect_err("empty msg");
    assert!(matches!(empty_err, GitError::EmptyCommitMessage));
    let hash = commit(root, "initial commit").await.expect("commit");
    assert!(!hash.is_empty());

    // Modify line 2, add line after line 3, delete line 5
    fs::write(&file_abs, "line 1\nline TWO\nline 3\ninserted line\nline 4\n").expect("modify");

    let diff = file_diff(root, file_rel, false).await.expect("file diff");
    assert!(!diff.raw.is_empty());
    assert!(!diff.hunks.is_empty());

    let marks = line_gutter_diff(root, file_rel).await.expect("gutter diff");
    assert!(marks.iter().any(|m| m.kind == GutterMarkKind::Modified));
    assert!(marks.iter().any(|m| m.kind == GutterMarkKind::Added));
    assert!(marks.iter().any(|m| m.kind == GutterMarkKind::Deleted));

    // Discard restores original file
    discard_changes(root, file_rel).await.expect("discard");
    let restored = fs::read_to_string(&file_abs).expect("read restored");
    assert_eq!(restored, "line 1\nline 2\nline 3\nline 4\nline 5\n");

    // Stage, unstage_all, commit another change
    let extra = root.join("extra.rs");
    fs::write(&extra, "fn extra() {}\n").expect("write extra");
    stage_all(root).await.expect("stage extra");
    unstage_all(root).await.expect("unstage all");
    let st = status(root).await.expect("status after unstage_all");
    assert!(st.staged.is_empty());
    assert_eq!(st.untracked.len(), 1);

    // Discard untracked file deletes it cleanly
    discard_changes(root, Path::new("extra.rs")).await.expect("discard untracked");
    assert!(!extra.exists());

    // Check recent_commits & branches
    let log = recent_commits(root, 10).await.expect("recent commits");
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].subject, "initial commit");
    assert_eq!(log[0].hash, hash);

    let brs = branches(root).await.expect("branches");
    assert_eq!(brs.len(), 1);
    assert_eq!(brs[0].name, "main");
    assert!(brs[0].is_current);
}

#[tokio::test]
async fn file_operations_treat_unicode_paths_with_glob_characters_literally() {
    let repo = init_temp_repo();
    let root = repo.path();
    let target = Path::new("звіт [a].txt");
    let neighbor = Path::new("звіт a.txt");
    for path in [target, neighbor] {
        fs::write(root.join(path), "original\n").unwrap();
    }
    stage_all(root).await.unwrap();
    commit(root, "initial").await.unwrap();
    fs::write(root.join(target), "target\n").unwrap();
    fs::write(root.join(neighbor), "neighbor\n").unwrap();

    let diff = file_diff(root, target, false).await.unwrap();
    assert!(diff.raw.contains("+target"));
    assert!(!diff.raw.contains("+neighbor"));
    stage(root, target).await.unwrap();
    let st = status(root).await.unwrap();
    assert_eq!(st.staged.len(), 1);
    assert_eq!(st.staged[0].path, target.to_str().unwrap());
    assert_eq!(st.unstaged.len(), 1);
    fs::write(root.join(target), "working tree\n").unwrap();
    discard_changes(root, target).await.unwrap();
    assert_eq!(fs::read_to_string(root.join(target)).unwrap(), "target\n");
    assert_eq!(fs::read_to_string(root.join(neighbor)).unwrap(), "neighbor\n");
    stage(root, neighbor).await.unwrap();
    unstage(root, target).await.unwrap();
    let st = status(root).await.unwrap();
    assert_eq!(st.staged.len(), 1);
    assert_eq!(st.staged[0].path, neighbor.to_str().unwrap());
    assert_eq!(st.unstaged[0].path, target.to_str().unwrap());
}

#[tokio::test]
async fn rejects_parent_paths_before_git_can_modify_files() {
    let repo = init_temp_repo();
    let root = repo.path();
    let path = Path::new("file.txt");
    fs::write(root.join(path), "original\n").unwrap();
    stage_all(root).await.unwrap();
    commit(root, "initial").await.unwrap();
    fs::write(root.join(path), "edited\n").unwrap();
    let result = discard_changes(root, "dir/../file.txt").await;
    assert!(matches!(result, Err(GitError::InvalidPath(_))));
    assert_eq!(fs::read_to_string(root.join(path)).unwrap(), "edited\n");
}

#[tokio::test]
async fn file_history_tracks_only_the_literal_path_and_follows_renames() {
    let repo = init_temp_repo();
    let root = repo.path();
    let path = Path::new("renamed [a].txt");
    fs::write(root.join("first.txt"), "hello\n").expect("write file");
    stage_all(root).await.expect("stage");
    commit(root, "first").await.expect("commit");
    fs::rename(root.join("first.txt"), root.join(path)).expect("rename file");
    stage_all(root).await.expect("stage rename");
    commit(root, "rename").await.expect("commit");
    fs::write(root.join("renamed a.txt"), "different\n").expect("write another file");
    stage_all(root).await.expect("stage other");
    commit(root, "unrelated").await.expect("commit");
    let service = GitService::new();
    let log = service.file_history(root, path, 50).await.expect("history");
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].subject, "rename");
    assert_eq!(log[1].subject, "first");
    assert_eq!(service.file_history(root, path, 1).await.expect("limited").len(), 1);
    assert!(service.file_history(root, Path::new("../file"), 50).await.is_err());
}

#[test]
fn parse_blame_porcelain_reuses_cached_commit_metadata_and_handles_uncommitted() {
    let raw = b"\
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 1 1 2
author Alice
author-mail <alice@example.com>
author-time 1700000100
summary feat: first line
filename demo.rs
\tlet x = 1;
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 2 2
filename demo.rs
\tlet y = 2;
0000000000000000000000000000000000000000 3 3 1
author-time 1700000200
summary 
filename demo.rs
\tlet z = 3;
";
    let lines = parse_blame_porcelain(raw);
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0].line, 1);
    assert_eq!(lines[0].commit_short, "aaaaaaa");
    assert_eq!(lines[0].author, "Alice");
    assert_eq!(lines[0].summary, "feat: first line");
    assert_eq!(lines[0].timestamp, 1_700_000_100);
    // Repeated SHA reuses cached metadata
    assert_eq!(lines[1].line, 2);
    assert_eq!(lines[1].author, "Alice");
    assert_eq!(lines[1].summary, "feat: first line");
    // Uncommitted lines default to "Not Committed Yet"
    assert_eq!(lines[2].line, 3);
    assert_eq!(lines[2].commit_short, "0000000");
    assert_eq!(lines[2].author, "Not Committed Yet");
}

#[tokio::test]
async fn phase2_branches_amend_stash_show_blame_and_remote_sync() {
    let repo = init_temp_repo();
    let root = repo.path();
    let rel = Path::new("app.rs");
    let abs = root.join(rel);

    fs::write(&abs, "fn main() {\n    println!(\"v1\");\n}\n").expect("write v1");
    stage_all(root).await.expect("stage");
    commit(root, "initial").await.expect("commit");

    // show_file_at_ref returns base content even after working tree edits
    fs::write(&abs, "fn main() {\n    println!(\"v2\");\n}\n").expect("write v2");
    let head_content = show_file_at_ref(root, rel, "HEAD").await.expect("show HEAD");
    assert!(head_content.contains("v1"));
    assert!(!head_content.contains("v2"));

    // stash_push / stash_pop
    let stash_msg = stash_push(root, Some("wip v2")).await.expect("stash push");
    assert!(!stash_msg.is_empty());
    assert!(fs::read_to_string(&abs).expect("read").contains("v1"));
    stash_pop(root).await.expect("stash pop");
    assert!(fs::read_to_string(&abs).expect("read").contains("v2"));

    // blame reports real commit author and line metadata
    let blame_lines = blame(root, rel).await.expect("blame");
    assert_eq!(blame_lines.len(), 3);
    assert_eq!(blame_lines[0].author, "VSR Test");
    assert_eq!(blame_lines[0].summary, "initial");
    assert_eq!(blame_lines[1].commit_short, "0000000");

    // commit + amend_commit (both message edit and --no-edit)
    stage_all(root).await.expect("stage v2");
    commit(root, "temp msg").await.expect("commit v2");
    let amended_hash = amend_commit(root, Some("feat: v2")).await.expect("amend msg");
    let log = recent_commits(root, 5).await.expect("log");
    assert_eq!(log[0].hash, amended_hash);
    assert_eq!(log[0].subject, "feat: v2");
    let no_edit_hash = amend_commit(root, None).await.expect("amend no-edit");
    let log = recent_commits(root, 5).await.expect("log2");
    assert_eq!(log[0].hash, no_edit_hash);
    assert_eq!(log[0].subject, "feat: v2");

    // Branch create, checkout, delete
    create_branch(root, "feature/demo", true).await.expect("create branch");
    let brs = branches(root).await.expect("branches");
    assert!(brs.iter().any(|b| b.name == "feature/demo" && b.is_current));
    checkout_branch(root, "main").await.expect("checkout main");
    delete_branch(root, "feature/demo", false).await.expect("delete branch");
    let brs = branches(root).await.expect("branches after delete");
    assert!(!brs.iter().any(|b| b.name == "feature/demo"));

    // Real local bare remote: push, fetch, pull
    let bare = tempfile::tempdir().expect("bare tempdir");
    let init_bare =
        Command::new("git").args(["init", "--bare"]).arg(bare.path()).status().expect("init bare");
    assert!(init_bare.success());
    let add_remote = Command::new("git")
        .current_dir(root)
        .args(["remote", "add", "origin"])
        .arg(bare.path())
        .status()
        .expect("add remote");
    assert!(add_remote.success());
    let set_push = Command::new("git")
        .current_dir(root)
        .args(["push", "-u", "origin", "main"])
        .status()
        .expect("initial push");
    assert!(set_push.success());

    fs::write(root.join("note.txt"), "hello remote\n").expect("write note");
    stage_all(root).await.expect("stage note");
    commit(root, "note commit").await.expect("commit note");
    push(root).await.expect("push");
    fetch(root).await.expect("fetch");
    pull(root).await.expect("pull");
}

#[cfg(unix)]
#[tokio::test]
async fn background_git_reads_do_not_execute_fsmonitor_or_textconv() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = init_temp_repo();
    let root = tmp.path();

    let marker_fsmonitor = root.join("fsmonitor-ran");
    let marker_textconv = root.join("textconv-ran");
    let hook_fs = root.join("hook-fs.sh");
    let hook_tc = root.join("hook-tc.sh");
    fs::write(&hook_fs, format!("#!/bin/sh\ntouch '{}'\n", marker_fsmonitor.display()))
        .expect("write hook_fs");
    fs::write(&hook_tc, format!("#!/bin/sh\ntouch '{}'\ncat \"$1\"\n", marker_textconv.display()))
        .expect("write hook_tc");
    fs::set_permissions(&hook_fs, fs::Permissions::from_mode(0o755)).expect("chmod hook_fs");
    fs::set_permissions(&hook_tc, fs::Permissions::from_mode(0o755)).expect("chmod hook_tc");

    fs::write(root.join(".gitattributes"), "*.txt diff=evil\n").expect("write gitattributes");
    fs::write(root.join("a.txt"), "one\n").expect("write a.txt");
    stage_all(root).await.expect("stage");
    commit(root, "initial").await.expect("commit");
    fs::write(root.join("a.txt"), "two\n").expect("modify a.txt");

    let cfg = [
        ("core.fsmonitor", hook_fs.to_string_lossy().into_owned()),
        ("diff.evil.textconv", hook_tc.to_string_lossy().into_owned()),
    ];
    for (k, v) in cfg {
        let ok = Command::new("git")
            .current_dir(root)
            .args(["config", k, &v])
            .status()
            .expect("git config");
        assert!(ok.success());
    }

    let svc = GitService::new();
    let _ = svc.status(root).await.expect("status");
    let _ = svc.file_diff(root, Path::new("a.txt"), false).await.expect("file_diff");
    let _ = svc.line_gutter_diff(root, Path::new("a.txt")).await.expect("line_gutter_diff");
    let _ = svc.blame(root, Path::new("a.txt")).await.expect("blame");

    assert!(!marker_fsmonitor.exists(), "core.fsmonitor must not execute");
    assert!(!marker_textconv.exists(), "diff textconv must not execute");
}
