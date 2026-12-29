use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use vsr_core::AppPaths;
use vsr_workspace::{
    apply_workspace_replacements, apply_workspace_replacements_checked, atomic_write,
    check_external_modification, coordination_lock_path, create_dir, create_file, delete_entry,
    fuzzy_filter_files, index_workspace_files, propagate_git_status_dirs, read_file_locked,
    read_modify_write_locked, rename_entry, search_workspace, search_workspace_replace_preview,
    should_ignore_watch_path, DeleteConfirmation, ExternalChangeStatus, FileLockGuard,
    FileSnapshot, FileTree, GlobFilter, RecentWorkspaces, ReplaceFileOutcome, SearchOptions,
    WatchEventKind, WorkspaceError, WorkspaceWatcher,
};

#[test]
fn glob_filter_distinguishes_direct_and_recursive_paths() {
    let assets = Path::new("assets");
    let candidates = [
        ("banner", assets.join("banner.png")),
        ("tile", assets.join("icons").join("tile.png")),
        ("text", assets.join("notes.txt")),
        ("archive", Path::new("assets-old").join("logo.png")),
    ];

    let direct = GlobFilter::compile_single("assets/*.png", false).expect("compile direct");
    let recursive =
        GlobFilter::compile_single("assets/**/*.png", false).expect("compile recursive");

    let direct_hits: Vec<&str> =
        candidates.iter().filter_map(|(name, p)| direct.is_match(p).then_some(*name)).collect();
    let recursive_hits: Vec<&str> =
        candidates.iter().filter_map(|(name, p)| recursive.is_match(p).then_some(*name)).collect();

    assert_eq!(direct_hits, vec!["banner"]);
    assert_eq!(recursive_hits, vec!["banner", "tile"]);

    // Exclude map honors only enabled entries
    let mut map = BTreeMap::new();
    map.insert("*.log".to_owned(), true);
    map.insert("*.md".to_owned(), false);
    let exc = GlobFilter::from_exclude_map(&map, false).expect("exclude map");
    assert!(exc.is_excluded(Path::new("nested/debug.log")));
    assert!(!exc.is_excluded(Path::new("README.md")));

    // Invalid glob surfaces as typed error
    let err = GlobFilter::compile_single("[unclosed", false).expect_err("invalid glob");
    assert!(matches!(err, WorkspaceError::InvalidGlob { .. }));
}

#[test]
fn file_tree_sorts_dirs_first_case_insensitive_and_loads_lazily() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join("zeta")).expect("mkdir zeta");
    fs::create_dir_all(root.join("Alpha").join("deep")).expect("mkdir Alpha/deep");
    fs::write(root.join("Alpha").join("inner.rs"), "fn inner() {}").expect("write inner");
    fs::write(root.join("Beta.txt"), "b").expect("write beta");
    fs::write(root.join("alpha.rs"), "a").expect("write alpha");
    fs::write(root.join(".hidden"), "h").expect("write hidden");
    fs::write(root.join("ignore.log"), "log").expect("write log");

    let excludes = vec!["*.log".to_owned()];
    let mut tree = FileTree::new(root, &excludes).expect("tree");

    let visible = tree.visible_rows();
    let names: Vec<&str> = visible.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["Alpha", "zeta", ".hidden", "alpha.rs", "Beta.txt"]);

    // Children of Alpha are NOT loaded yet (lazy)
    let alpha_path = root.join("Alpha");
    let alpha_node = tree.find_node(&alpha_path).expect("find alpha");
    assert!(!alpha_node.children_loaded);
    assert!(!alpha_node.expanded);

    // Expanding loads direct children only
    assert!(tree.expand(&alpha_path).expect("expand"));
    let visible = tree.visible_rows();
    let names: Vec<(&str, usize)> = visible.iter().map(|r| (r.name.as_str(), r.depth)).collect();
    assert_eq!(
        names,
        vec![
            ("Alpha", 0),
            ("deep", 1),
            ("inner.rs", 1),
            ("zeta", 0),
            (".hidden", 0),
            ("alpha.rs", 0),
            ("Beta.txt", 0),
        ]
    );
    assert!(!tree.find_node(&alpha_path.join("deep")).expect("deep").children_loaded);

    // Refresh preserves expanded Alpha
    fs::write(alpha_path.join("added.rs"), "new").expect("write added");
    tree.refresh_dir(root).expect("refresh");
    assert!(tree.find_node(&alpha_path).expect("alpha").expanded);
    assert!(tree.visible_rows().iter().any(|r| r.name == "added.rs" && r.depth == 1));

    // Toggle hidden files off
    tree.set_show_hidden(false).expect("hide dotfiles");
    assert!(!tree.visible_rows().iter().any(|r| r.name == ".hidden"));
}

#[test]
fn atomic_save_and_safe_fs_operations() {
    let dir = TempDir::new().expect("tempdir");
    let file = dir.path().join("notes.txt");

    create_file(&file, b"original content").expect("create");
    let dup = create_file(&file, b"overwrite").expect_err("already exists");
    assert!(matches!(dup, WorkspaceError::AlreadyExists(_)));

    // Failed read-modify-write leaves original content untouched
    let fail = read_modify_write_locked(&file, |_| {
        Err(WorkspaceError::Task("simulated failure".to_owned()))
    });
    assert!(fail.is_err());
    assert_eq!(read_file_locked(&file).expect("read"), b"original content".to_vec());

    // Successful atomic write updates cleanly
    atomic_write(&file, b"updated content").expect("atomic write");
    assert_eq!(fs::read(&file).expect("read"), b"updated content".to_vec());

    // Safe mkdir, rename, and delete confirmation guard
    let sub = dir.path().join("folder");
    create_dir(&sub).expect("mkdir");
    let renamed = sub.join("renamed.txt");
    rename_entry(&file, &renamed, false).expect("rename");
    assert!(!file.exists());
    assert!(renamed.exists());

    let unconfirmed = delete_entry(&renamed, DeleteConfirmation::Unconfirmed)
        .expect_err("must require confirmation");
    assert!(matches!(unconfirmed, WorkspaceError::DeleteNotConfirmed(_)));
    assert!(renamed.exists());

    delete_entry(&renamed, DeleteConfirmation::Confirmed).expect("delete confirmed");
    assert!(!renamed.exists());
}

#[test]
fn search_workspace_supports_regex_word_case_globs_skip_and_cancel() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    fs::create_dir_all(root.join("src")).expect("src");
    fs::create_dir_all(root.join("src/sub")).expect("src/sub");
    fs::create_dir_all(root.join("target")).expect("target");
    fs::create_dir_all(root.join("node_modules")).expect("node_modules");
    fs::create_dir_all(root.join(".git")).expect(".git");

    fs::write(root.join("src/main.rs"), "fn main() {\n    let foo = 1;\n    let foobar = 2;\n}\n")
        .expect("main.rs");
    fs::write(root.join("src/sub/helper.rs"), "pub fn FOO() {}\n").expect("helper.rs");
    fs::write(root.join("src/data.txt"), "foo inside txt\n").expect("data.txt");
    fs::write(root.join("src/bin.dat"), b"foo\0bar\0baz").expect("bin.dat");
    fs::write(root.join("target/gen.rs"), "foo in target\n").expect("target");
    fs::write(root.join("node_modules/pkg.js"), "foo in nm\n").expect("nm");
    fs::write(root.join(".git/config"), "foo in git\n").expect("git");

    // Case-insensitive literal skips target/node_modules/.git and binary files
    let summary = search_workspace(root, &SearchOptions::literal("foo")).expect("search");
    assert!(!summary.cancelled);
    assert_eq!(summary.results.len(), 4);
    assert!(summary.results.iter().all(|r| !r.path.to_string_lossy().contains("target")));
    assert!(summary.results.iter().all(|r| !r.path.to_string_lossy().contains("node_modules")));
    assert!(summary.results.iter().all(|r| !r.path.to_string_lossy().contains(".git")));

    // Whole-word + case-sensitive + direct include glob src/*.rs (must NOT hit src/sub/helper.rs)
    let opts = SearchOptions {
        query: "foo".to_owned(),
        case_sensitive: true,
        whole_word: true,
        include_globs: vec!["src/*.rs".to_owned()],
        ..SearchOptions::default()
    };
    let summary = search_workspace(root, &opts).expect("filtered search");
    assert_eq!(summary.results.len(), 1);
    assert_eq!(summary.results[0].line, 2);
    assert_eq!(summary.results[0].match_ranges, vec![(8, 11)]);
    assert_eq!(&summary.results[0].line_text[8..11], "foo");

    // Regex search + max_results cap
    let opts = SearchOptions {
        query: r"foo\w*".to_owned(),
        is_regex: true,
        max_results: 2,
        ..SearchOptions::default()
    };
    let summary = search_workspace(root, &opts).expect("regex search");
    assert!(summary.truncated);
    assert_eq!(summary.results.len(), 2);

    // Pre-cancelled flag stops cleanly
    let cancel = Arc::new(AtomicBool::new(true));
    let opts =
        SearchOptions { query: "foo".to_owned(), cancel: Some(cancel), ..SearchOptions::default() };
    let summary = search_workspace(root, &opts).expect("cancelled search");
    assert!(summary.cancelled);
    assert!(summary.results.is_empty());

    // Quick Open index + fuzzy filter
    let files = index_workspace_files(root, &["*.dat".to_owned()], 100, None).expect("index");
    let ranked = fuzzy_filter_files(&files, root, "hlp", 5);
    assert_eq!(ranked[0].relative_path, "src/sub/helper.rs");
}

#[test]
fn search_long_unicode_line_preserves_columns_counts_and_replacements() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("long.txt");
    let prefix = "界".repeat(300);
    let line = format!("{prefix}λ λ{}λ", "🦀".repeat(200));
    fs::write(&path, &line).expect("fixture");
    let options = SearchOptions::literal("λ");
    let summary = search_workspace(dir.path(), &options).expect("search");
    let hit = &summary.results[0];
    assert_eq!(hit.column, 301);
    assert_eq!(hit.match_count, 3);
    assert!(hit.line_text.len() <= 512);
    assert_eq!(hit.match_ranges.len(), 2);
    for &(start, end) in &hit.match_ranges {
        assert_eq!(&hit.line_text[start..end], "λ");
    }
    assert!(hit.line_text.starts_with('界'));
    assert!(hit.line_text.ends_with('🦀'));

    let preview = search_workspace_replace_preview(dir.path(), &options, "Ω").expect("preview");
    assert_eq!(preview[0].replacement_count, hit.match_count);
    let applied = apply_workspace_replacements(dir.path(), &options, "Ω").expect("replace");
    assert_eq!(applied.replacements_applied, hit.match_count);
    assert_eq!(fs::read_to_string(path).expect("read"), line.replace('λ', "Ω"));
}

#[test]
fn recent_workspaces_persist_pin_prune_and_recover() {
    let dir = TempDir::new().expect("tempdir");
    let paths = AppPaths::from_root_dirs(
        dir.path().join("cfg"),
        dir.path().join("data"),
        dir.path().join("cache"),
    );

    let mut recent = RecentWorkspaces::load_from_app_paths(&paths).expect("load empty");
    recent.record_open_at(dir.path().join("proj_a"), 100, 2);
    recent.record_open_at(dir.path().join("proj_b"), 200, 2);
    assert_eq!(recent.toggle_pin(&dir.path().join("proj_a")), Some(true));
    recent.record_open_at(dir.path().join("proj_c"), 300, 2);
    recent.record_open_at(dir.path().join("proj_d"), 400, 2);

    // Pinned proj_a survives pruning; only 2 most recent unpinned remain (proj_d, proj_c)
    recent.save_to_app_paths(&paths).expect("save");
    let loaded = RecentWorkspaces::load_from_app_paths(&paths).expect("reload");
    let names: Vec<&str> = loaded.entries().iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["proj_a", "proj_d", "proj_c"]);

    // Corrupt file falls back cleanly
    fs::write(paths.recent_workspaces_path(), b"{not valid json").expect("corrupt");
    let recovered = RecentWorkspaces::load_or_default(&paths.recent_workspaces_path());
    assert!(recovered.entries().is_empty());
}

#[tokio::test]
async fn workspace_watcher_emits_debounced_events() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().join("target").join("project");
    fs::create_dir_all(root.join("node_modules")).unwrap();
    let mut watcher =
        WorkspaceWatcher::start(&root, Duration::from_millis(80)).expect("start watcher");

    let target = root.join("watched.txt");
    fs::write(root.join("node_modules").join("ignored.txt"), "dependency").unwrap();
    fs::write(&target, "hello watcher").expect("write watched");

    let batch = tokio::time::timeout(Duration::from_secs(3), watcher.recv())
        .await
        .expect("watcher timeout")
        .expect("watcher channel open");

    assert!(batch.iter().any(|ev| {
        ev.path.file_name() == target.file_name()
            && matches!(ev.kind, WatchEventKind::Created | WatchEventKind::Modified)
    }));
    assert!(batch
        .iter()
        .all(|ev| ev.path.file_name() != Some(std::ffi::OsStr::new("ignored.txt"))));
}

#[test]
fn propagate_git_status_dirs_rolls_up_highest_priority_badges() {
    let root = Path::new("/repo");
    let statuses = vec![
        (Path::new("src/ui/panel.rs"), "U"),
        (Path::new("src/ui/editor.rs"), "M"),
        (Path::new("/repo/src/core/types.rs"), "A"),
        (Path::new("src/core/err.rs"), "!"),
        (Path::new("README.md"), "M"),
    ];

    let dirs = propagate_git_status_dirs(root, &statuses);
    assert_eq!(dirs.get(Path::new("/repo/src/ui")).map(String::as_str), Some("M"));
    assert_eq!(dirs.get(Path::new("/repo/src/core")).map(String::as_str), Some("!"));
    assert_eq!(dirs.get(Path::new("/repo/src")).map(String::as_str), Some("!"));
    assert!(!dirs.contains_key(root));
}

#[test]
fn file_snapshot_detects_external_changes_and_deletions() {
    let dir = TempDir::new().expect("tempdir");
    let file = dir.path().join("doc.rs");
    fs::write(&file, "abcd").expect("write");

    let snap = FileSnapshot::capture(&file).expect("capture");
    let (loaded, baseline) = FileSnapshot::read(&file).expect("load once");
    assert_eq!(loaded, b"abcd");
    assert_eq!(baseline, snap);
    assert_eq!(
        check_external_modification(&file, &snap).expect("check"),
        ExternalChangeStatus::Unchanged
    );

    // Same content rewrite remains Unchanged
    fs::write(&file, "abcd").expect("rewrite same");
    assert_eq!(
        check_external_modification(&file, &snap).expect("check same"),
        ExternalChangeStatus::Unchanged
    );

    // Same-length modification is detected immediately via hash
    fs::write(&file, "wxyz").expect("rewrite diff");
    assert_eq!(baseline, FileSnapshot::from_bytes(&loaded, baseline.mtime_unix_nanos));
    assert!(matches!(
        check_external_modification(&file, &baseline).unwrap(),
        ExternalChangeStatus::Modified(_)
    ));
    let status = check_external_modification(&file, &snap).expect("check diff");
    assert!(matches!(status, ExternalChangeStatus::Modified(_)));

    // Deletion is detected cleanly
    fs::remove_file(&file).expect("remove");
    assert_eq!(
        check_external_modification(&file, &snap).expect("check deleted"),
        ExternalChangeStatus::Deleted
    );
}

#[test]
fn watcher_ignores_git_objects_target_and_node_modules() {
    assert!(should_ignore_watch_path(Path::new(".git/objects/ab/1234")));
    assert!(should_ignore_watch_path(Path::new(".git/index.lock")));
    assert!(should_ignore_watch_path(Path::new("target/debug/app")));
    assert!(should_ignore_watch_path(Path::new("node_modules/pkg/index.js")));
    assert!(!should_ignore_watch_path(Path::new("src/main.rs")));
    assert!(!should_ignore_watch_path(Path::new(".git/HEAD")));
    assert!(!should_ignore_watch_path(Path::new("src/target.rs")));
}

#[test]
fn fuzzy_ranking_rewards_adjacent_multibyte_characters() {
    let files = [PathBuf::from("яxзык"), PathBuf::from("языxк")];
    let matches = fuzzy_filter_files(&files, Path::new(""), "яз", 2);
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0].path, files[1]);
    assert_eq!(matches[0].score, matches[1].score + 14);
}

#[cfg(unix)]
#[test]
fn dangling_symlinks_count_as_existing_entries() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new().unwrap();
    let from = dir.path().join("from");
    let to = dir.path().join("to");
    symlink("first-missing", &from).unwrap();
    symlink("second-missing", &to).unwrap();
    assert!(matches!(create_dir(&to), Err(WorkspaceError::AlreadyExists(path)) if path == to));
    assert!(matches!(
        rename_entry(&from, &to, false),
        Err(WorkspaceError::AlreadyExists(path)) if path == to
    ));
    assert_eq!(fs::read_link(&to).unwrap(), Path::new("second-missing"));
    assert!(rename_entry(&from, &to, true).is_ok());
    assert_eq!(fs::read_link(&to).unwrap(), Path::new("first-missing"));
}

#[cfg(unix)]
#[test]
fn coordination_lock_directory_and_file_are_private() {
    use std::os::unix::fs::MetadataExt;

    if let Some(target) = std::env::var_os("VSR_WORKSPACE_CHECK_LOCK_TARGET") {
        let lock = coordination_lock_path(Path::new(&target));
        assert!(matches!(
            FileLockGuard::try_lock_exclusive(&lock),
            Err(WorkspaceError::FileLocked(_))
        ));
        return;
    }

    let dir = TempDir::new().unwrap();
    let target = dir.path().join("file");
    let lock = coordination_lock_path(&target);
    let _guard = FileLockGuard::lock_exclusive(&lock).unwrap();
    let lock_dir = fs::symlink_metadata(lock.parent().unwrap()).unwrap();
    let lock_file = fs::symlink_metadata(&lock).unwrap();
    assert!(lock_dir.is_dir());
    assert!(lock_file.is_file());
    assert_eq!(lock_dir.uid(), lock_file.uid());
    assert_eq!(lock_dir.mode() & 0o077, 0);
    assert_eq!(lock_file.mode() & 0o077, 0);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "coordination_lock_directory_and_file_are_private"])
        .env("VSR_WORKSPACE_CHECK_LOCK_TARGET", &target)
        .env("XDG_CACHE_HOME", dir.path().join("other-cache"))
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn replace_plan_preserves_bom_line_endings_captures_and_zero_width_matches() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("example.txt");
    let roots = [dir.path().to_owned()];
    for (query, replacement, expected, count) in [
        (r"^(foo)$", "${1}☀", "\u{feff}foo☀\r\nfoo☀\n\r\n雪", 2),
        (r"^", "+", "\u{feff}+foo\r\n+foo\n+\r\n+雪", 4),
        (r"$", "!", "\u{feff}foo!\r\nfoo!\n!\r\n雪!", 4),
        (r"^(?P<first>f)oo", "$$${first}", "\u{feff}$f\r\n$f\n\r\n雪", 2),
    ] {
        fs::write(&file, "\u{feff}foo\r\nfoo\n\r\n雪").unwrap();
        let options = SearchOptions { is_regex: true, ..SearchOptions::literal(query) };
        let search = search_workspace(dir.path(), &options).unwrap();
        let plan = vsr_workspace::preview_replacements(&roots, &options, replacement).unwrap();
        assert_eq!(plan.snapshots.len(), 1);
        assert_eq!(plan.changes.len(), count);
        assert_eq!(search.results.len(), count);
        for (hit, change) in search.results.iter().zip(&plan.changes) {
            assert_eq!((hit.line, &hit.line_text), (change.line, &change.old_line));
        }
        assert_eq!(plan.apply(None).unwrap().replacements_applied, count);
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
    }
}

#[test]
fn replace_plan_has_one_budget_and_one_baseline_per_file_across_roots() {
    let dir = TempDir::new().unwrap();
    let roots = [dir.path().join("one"), dir.path().join("two")];
    for root in &roots {
        fs::create_dir(root).unwrap();
        fs::write(root.join("same.txt"), "abc abc\nabc\n").unwrap();
    }
    let (one, two) = (roots[0].join("same.txt"), roots[1].join("same.txt"));
    let mut options = SearchOptions { max_results: 3, ..SearchOptions::literal("abc") };
    let err = vsr_workspace::preview_replacements(&roots, &options, "$1").unwrap_err();
    assert!(err.to_string().contains("More than 3 matching lines"));
    options.max_results = 4;
    let plan = vsr_workspace::preview_replacements(&roots, &options, "$1").unwrap();
    assert_eq!(plan.snapshots.len(), 2);
    assert_eq!(plan.changes.len(), 4);
    let first = plan.snapshots[&one];
    assert_eq!(first, FileSnapshot::from_bytes(b"abc abc\nabc\n", first.mtime_unix_nanos));
    fs::write(&one, "new abc\nabc\n").unwrap();
    let added = roots[0].join("after.txt");
    fs::write(&added, "abc").unwrap();
    let summary = plan.apply(None).unwrap();
    assert_eq!(summary.files_modified, 1);
    assert_eq!(summary.replacements_applied, 3);
    assert!(matches!(summary.results[0].outcome, ReplaceFileOutcome::Modified(_)));
    assert_eq!(fs::read_to_string(&one).unwrap(), "new abc\nabc\n");
    assert_eq!(fs::read_to_string(&two).unwrap(), "$1 $1\n$1\n");
    assert_eq!(fs::read_to_string(&added).unwrap(), "abc");
}

#[test]
fn only_the_reviewed_lines_can_be_written_and_a_bad_preview_fails_closed() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("list.txt");
    let roots = [dir.path().to_owned()];
    let options = SearchOptions::literal("abc");
    fs::write(&path, "abc\r\nabc\r\n").unwrap();
    let mut plan = vsr_workspace::preview_replacements(&roots, &options, "X").unwrap();
    let cancel = AtomicBool::new(true);
    assert!(plan.clone().apply(Some(&cancel)).unwrap().cancelled);
    let mut mismatch = plan.clone();
    mismatch.changes[1].old_line = "invalid".into();
    assert!(matches!(
        mismatch.apply(None).unwrap().results[0].outcome,
        ReplaceFileOutcome::Error(_)
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), "abc\r\nabc\r\n");
    plan.changes.remove(0);
    assert_eq!(plan.apply(None).unwrap().replacements_applied, 1);
    assert_eq!(fs::read_to_string(&path).unwrap(), "abc\r\nX\r\n");
}

#[test]
fn replacement_never_consumes_unpreviewed_line_breaks() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("пример.txt");
    let input = "foo bar\r\nfoo\r\nbar\r\n";
    let options = SearchOptions { is_regex: true, ..SearchOptions::literal(r"foo\s+bar") };
    for checked in [true, false] {
        fs::write(&path, input).unwrap();
        let previews = search_workspace_replace_preview(dir.path(), &options, "X").unwrap();
        assert_eq!(previews.len(), 1);
        assert_eq!(previews[0].replacement_count, 1);
        assert_eq!(previews[0].new_line, "X");
        let count = if checked {
            let snapshots = BTreeMap::from([(path.clone(), FileSnapshot::capture(&path).unwrap())]);
            apply_workspace_replacements_checked(dir.path(), &options, "X", &snapshots)
                .unwrap()
                .replacements_applied
        } else {
            apply_workspace_replacements(dir.path(), &options, "X").unwrap().replacements_applied
        };
        assert_eq!(fs::read_to_string(&path).unwrap(), "X\r\nfoo\r\nbar\r\n");
        assert_eq!(count, 1);
    }
}

#[test]
fn workspace_replace_preview_and_apply_preserve_literal_and_regex_semantics() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    let f1 = root.join("a.rs");
    let f2 = root.join("b.rs");
    let f3 = root.join("unchanged.rs");
    let fbin = root.join("blob.bin");

    fs::write(&f1, "let old_val = 1;\nlet old_val2 = old_val;\n").expect("write f1");
    fs::write(&f2, "fn foo_bar() {}\n").expect("write f2");
    fs::write(&f3, "nothing matches here\n").expect("write f3");
    fs::write(&fbin, b"old_val\0binary").expect("write fbin");

    // Literal preview + apply does NOT expand `$1`
    let lit_opts =
        SearchOptions { query: "old_val".to_owned(), whole_word: true, ..SearchOptions::default() };
    let previews = search_workspace_replace_preview(root, &lit_opts, "new_$1").expect("preview");
    assert_eq!(previews.len(), 2);
    assert_eq!(previews[0].new_line, "let new_$1 = 1;");
    assert!(fs::read_to_string(&f1).expect("read").contains("old_val"));

    let summary = apply_workspace_replacements(root, &lit_opts, "new_$1").expect("apply");
    assert_eq!(summary.files_modified, 1);
    assert_eq!(summary.replacements_applied, 2);
    assert_eq!(summary.skipped_files.len(), 1);
    assert_eq!(
        fs::read_to_string(&f1).expect("read updated"),
        "let new_$1 = 1;\nlet old_val2 = new_$1;\n"
    );

    // Regex apply expands `${1}` capture group
    let re_opts = SearchOptions {
        query: r"foo_(\w+)".to_owned(),
        is_regex: true,
        ..SearchOptions::default()
    };
    let summary = apply_workspace_replacements(root, &re_opts, "baz_${1}").expect("regex apply");
    assert_eq!(summary.files_modified, 1);
    assert_eq!(summary.replacements_applied, 1);
    assert_eq!(fs::read_to_string(&f2).expect("read f2"), "fn baz_bar() {}\n");
    assert_eq!(fs::read_to_string(&f3).expect("read f3"), "nothing matches here\n");
}

#[test]
fn checked_replace_refuses_modified_and_deleted_expected_files() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    let modified = root.join("modified.rs");
    let deleted = root.join("deleted.rs");
    let clean = root.join("clean.rs");

    fs::write(&modified, "let old_val = 1;\n").expect("write modified");
    fs::write(&deleted, "let old_val = 2;\n").expect("write deleted");
    fs::write(&clean, "let old_val = 3;\n").expect("write clean");

    // Simulate preview-time snapshots.
    let mut expected = BTreeMap::new();
    expected.insert(modified.clone(), FileSnapshot::capture(&modified).expect("snap modified"));
    expected.insert(deleted.clone(), FileSnapshot::capture(&deleted).expect("snap deleted"));
    expected.insert(clean.clone(), FileSnapshot::capture(&clean).expect("snap clean"));

    // External changes after preview.
    fs::write(&modified, "let old_val = 999;\n").expect("external modify");
    fs::remove_file(&deleted).expect("external delete");

    let opts = SearchOptions::literal("old_val");
    let summary =
        apply_workspace_replacements_checked(root, &opts, "new_val", &expected).expect("apply");

    let outcome_of = |path: &Path| {
        summary
            .results
            .iter()
            .find(|r| r.path == path)
            .expect("per-file result present")
            .outcome
            .clone()
    };
    assert!(matches!(outcome_of(&modified), ReplaceFileOutcome::Modified(_)));
    assert_eq!(outcome_of(&deleted), ReplaceFileOutcome::Deleted);
    assert!(matches!(outcome_of(&clean), ReplaceFileOutcome::Applied { replacements: 1 }));

    // Externally modified content is untouched; the deleted file is NOT recreated.
    assert_eq!(fs::read_to_string(&modified).expect("read modified"), "let old_val = 999;\n");
    assert!(!deleted.exists());
    assert_eq!(fs::read_to_string(&clean).expect("read clean"), "let new_val = 3;\n");
    assert_eq!(summary.files_modified, 1);
    assert_eq!(summary.replacements_applied, 1);
}

#[test]
fn checked_replace_empty_match_regex_never_recreates_deleted_file() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    let file = root.join("gone.rs");
    fs::write(&file, "abc\n").expect("write");
    let snap = FileSnapshot::capture(&file).expect("snap");
    fs::remove_file(&file).expect("delete");

    let mut expected = BTreeMap::new();
    expected.insert(file.clone(), snap);

    // `x*` matches the empty string, so a naive read-modify-write over missing content
    // would recreate the file. The checked variant must refuse and report `Deleted`.
    let opts = SearchOptions { query: "x*".to_owned(), is_regex: true, ..SearchOptions::default() };
    let summary = apply_workspace_replacements_checked(root, &opts, "y", &expected).expect("apply");
    assert_eq!(summary.results.len(), 1);
    assert_eq!(summary.results[0].path, file);
    assert_eq!(summary.results[0].outcome, ReplaceFileOutcome::Deleted);
    assert!(!file.exists());
    assert_eq!(summary.files_modified, 0);
    assert_eq!(summary.replacements_applied, 0);
}

#[test]
fn checked_replace_matches_preview_literal_and_regex_semantics() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    let f1 = root.join("a.rs");
    let f2 = root.join("b.rs");

    fs::write(&f1, "let old_val = 1;\nlet old_val2 = old_val;\n").expect("write f1");
    fs::write(&f2, "fn foo_bar() {}\n").expect("write f2");

    // Literal apply does NOT expand `$1`, matching the preview.
    let lit_opts =
        SearchOptions { query: "old_val".to_owned(), whole_word: true, ..SearchOptions::default() };
    let previews = search_workspace_replace_preview(root, &lit_opts, "new_$1").expect("preview");
    assert_eq!(previews.len(), 2);

    let mut expected = BTreeMap::new();
    expected.insert(f1.clone(), FileSnapshot::capture(&f1).expect("snap f1"));
    let summary = apply_workspace_replacements_checked(root, &lit_opts, "new_$1", &expected)
        .expect("literal apply");
    assert_eq!(summary.files_modified, 1);
    assert_eq!(summary.replacements_applied, 2);
    assert_eq!(
        fs::read_to_string(&f1).expect("read f1"),
        "let new_$1 = 1;\nlet old_val2 = new_$1;\n"
    );
    // b.rs had no literal match and was left untouched.
    assert_eq!(fs::read_to_string(&f2).expect("read f2"), "fn foo_bar() {}\n");

    // Regex apply expands `${1}` capture groups, matching the preview.
    let re_opts = SearchOptions {
        query: r"foo_(\w+)".to_owned(),
        is_regex: true,
        ..SearchOptions::default()
    };
    let previews =
        search_workspace_replace_preview(root, &re_opts, "baz_${1}").expect("regex preview");
    assert_eq!(previews.len(), 1);

    let mut expected = BTreeMap::new();
    expected.insert(f2.clone(), FileSnapshot::capture(&f2).expect("snap f2"));
    let summary = apply_workspace_replacements_checked(root, &re_opts, "baz_${1}", &expected)
        .expect("regex apply");
    assert_eq!(summary.files_modified, 1);
    assert_eq!(summary.replacements_applied, 1);
    assert_eq!(fs::read_to_string(&f2).expect("read f2"), "fn baz_bar() {}\n");
}

#[test]
fn checked_replace_leaves_unpreviewed_walked_files_untouched() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    let previewed = root.join("previewed.rs");
    let unpreviewed = root.join("unpreviewed.rs");

    fs::write(&previewed, "old_val\n").expect("write previewed");
    fs::write(&unpreviewed, "old_val\n").expect("write unpreviewed");

    let mut expected = BTreeMap::new();
    expected.insert(previewed.clone(), FileSnapshot::capture(&previewed).expect("snapshot"));

    let summary = apply_workspace_replacements_checked(
        root,
        &SearchOptions::literal("old_val"),
        "new_val",
        &expected,
    )
    .expect("checked apply");

    assert_eq!(summary.results.len(), 1);
    assert_eq!(summary.results[0].path, previewed);
    assert_eq!(fs::read_to_string(&previewed).expect("read previewed"), "new_val\n");
    assert_eq!(
        fs::read_to_string(&unpreviewed).expect("read unpreviewed"),
        "old_val\n",
        "a file absent from the preview snapshots must never be modified"
    );
    assert!(!summary.cancelled);
}

#[test]
fn checked_replace_exposes_cancelled_partial_results() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    let first = root.join("a.rs");
    let second = root.join("b.rs");
    let third = root.join("c.rs");

    let mut expected = BTreeMap::new();
    for file in [&first, &second, &third] {
        fs::write(file, "old_val\n").expect("write expected file");
        expected.insert(file.clone(), FileSnapshot::capture(file).expect("snapshot"));
    }

    let cancel = Arc::new(AtomicBool::new(false));
    // Keep the checked operation from finishing while the test cancels it after the first write.
    let second_lock =
        FileLockGuard::lock_exclusive(&coordination_lock_path(&second)).expect("lock second");
    let thread_root = root.to_path_buf();
    let thread_expected = expected.clone();
    let thread_cancel = Arc::clone(&cancel);
    let handle = thread::spawn(move || {
        let options = SearchOptions {
            query: "old_val".to_owned(),
            cancel: Some(thread_cancel),
            ..SearchOptions::default()
        };
        apply_workspace_replacements_checked(&thread_root, &options, "new_val", &thread_expected)
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    while fs::read_to_string(&first).expect("read first") != "new_val\n" {
        assert!(Instant::now() < deadline, "first expected file was not processed");
        thread::sleep(Duration::from_millis(10));
    }
    cancel.store(true, Ordering::SeqCst);
    drop(second_lock);

    let summary = handle.join().expect("checked replace thread").expect("checked apply");
    assert!(summary.cancelled, "cancellation must be visible to the caller");
    assert!(
        summary.results.len() < expected.len(),
        "a cancelled summary must contain only the completed partial results"
    );
    assert_eq!(
        fs::read_to_string(&third).expect("read third"),
        "old_val\n",
        "processing must stop after cancellation"
    );
}

#[test]
fn sibling_roots_expand_and_refresh_independently() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir_all(b.join("src")).unwrap();
    let mut tree = vsr_workspace::FileTree::from_folders(
        &[(a.clone(), "client".into()), (b.clone(), "api".into())],
        &[],
    )
    .unwrap();
    assert_eq!(tree.root().children[1].name, "api");
    assert!(tree.expand(&b.join("src")).unwrap());
    std::fs::write(b.join("src/data"), "hello").unwrap();
    tree.refresh_dir(&a).unwrap();
    assert!(tree.find_node(&b.join("src/data")).is_some());
}

#[test]
fn conditional_exclusions_only_use_sibling_names_and_prune_matching_directories(
) -> vsr_workspace::Result<()> {
    let temp = TempDir::new()?;
    let root = temp.path().canonicalize()?;
    for dir in ["code", "other", "code/out", "other/out"] {
        fs::create_dir_all(root.join(dir))?;
    }
    for file in [
        "code/猫.main.js",
        "code/猫.main.ts",
        "code/.enabled",
        "code/plain.js",
        "code/out/hidden.js",
        "other/out/visible.js",
        "other/猫.main.js",
        "other/test.js",
        "other/test.ts",
    ] {
        fs::write(root.join(file), "target_value")?;
    }
    let options = SearchOptions {
        sibling_exclude_globs: vec![
            ("code/*.js".into(), "$(basename).ts".into()),
            ("**/out".into(), ".enabled".into()),
        ],
        exclude_globs: vec!["*.ts".into(), ".enabled".into()],
        ..SearchOptions::literal("target_value")
    };
    let filter = GlobFilter::from_patterns(&options.exclude_globs, false)?
        .with_siblings(&options.sibling_exclude_globs, false)?;
    let mut tree = FileTree::with_filter(&root, filter.clone(), false)?;
    tree.expand(&root.join("code"))?;
    tree.expand(&root.join("other"))?;
    tree.expand(&root.join("other/out"))?;
    let paths = vsr_workspace::index_workspace_files_filtered(&root, &filter, 100, None)?;
    let search = search_workspace(&root, &options)?;
    assert_eq!(paths.len(), 4);
    assert_eq!(search.results.len(), 4);
    for file in ["code/plain.js", "other/out/visible.js", "other/猫.main.js", "other/test.js"] {
        let path = root.join(file);
        assert!(paths.contains(&path), "{path:?}");
        assert!(search.results.iter().any(|hit| hit.path == path));
        assert!(tree.find_node(&path).is_some());
    }
    for file in ["code/猫.main.js", "code/out", "code/out/hidden.js"] {
        assert!(tree.find_node(&root.join(file)).is_none());
    }
    fs::remove_file(root.join("code/猫.main.ts"))?;
    tree.refresh_dir(&root.join("code"))?;
    assert!(tree.find_node(&root.join("code/猫.main.js")).is_some());
    assert_eq!(search_workspace(&root, &options)?.results.len(), 5);
    Ok(())
}

#[test]
fn sibling_rules_cannot_select_paths_or_mask_unrelated_file_names() {
    for invalid in [
        "",
        ".",
        "..",
        "../$(basename).ts",
        r".\other",
        "C:other",
        "abc\0x",
        "$(basename)$(basename)",
    ] {
        assert!(matches!(
            GlobFilter::empty().with_siblings(&[("*.js".into(), invalid.into())], false),
            Err(WorkspaceError::InvalidSibling(_))
        ));
    }
    assert!(GlobFilter::empty().with_siblings(&[("[".into(), "literal".into())], false).is_err());
}

#[test]
fn find_in_folder_keeps_root_filters_literal_paths_and_preview_scope() -> vsr_workspace::Result<()>
{
    let temp = TempDir::new()?;
    let root = temp.path().canonicalize()?;
    let folder = root.join("src/a[1], λ");
    fs::create_dir_all(folder.join("sub"))?;
    fs::create_dir_all(root.join("src/a1, λ"))?;
    for path in [
        "src/a[1], λ/hit.txt",
        "src/a[1], λ/sub/hit.txt",
        "src/a[1], λ/hit.md",
        "src/a[1], λ/hidden.txt",
        "src/a1, λ/hit.txt",
        "src/hit.txt",
    ] {
        fs::write(root.join(path), "needle")?;
    }
    let mut options = SearchOptions {
        folder_scope: Some(folder.clone()),
        include_globs: vec!["src/**/*.txt".into()],
        folder_exclude_globs: BTreeMap::from([(root.clone(), vec!["**/hidden.txt".into()])]),
        ..SearchOptions::literal("needle")
    };
    let summary = search_workspace(&root, &options)?;
    assert_eq!(summary.files_searched, 2);
    assert_eq!(summary.results.len(), 2);
    assert!(summary.results.iter().all(|hit| hit.path.starts_with(&folder)));
    let plan = vsr_workspace::preview_replacements(std::slice::from_ref(&root), &options, "done")?;
    assert_eq!(plan.apply(None)?.files_modified, 2);
    assert_eq!(fs::read_to_string(folder.join("sub/hit.txt"))?, "done");
    assert_eq!(fs::read_to_string(root.join("src/a1, λ/hit.txt"))?, "needle");
    assert_eq!(fs::read_to_string(folder.join("hidden.txt"))?, "needle");
    options.query = "done".into();
    options.folder_exclude_globs.insert(root.clone(), vec!["src".into()]);
    assert!(search_workspace(&root, &options)?.results.is_empty());
    options.folder_scope = Some(root.join("missing"));
    assert!(search_workspace(&root, &options).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn find_in_folder_rejects_directory_redirected_after_preview() -> vsr_workspace::Result<()> {
    let temp = TempDir::new()?;
    let root = temp.path().canonicalize()?;
    let folder = root.join("project");
    let other = root.join("sibling");
    fs::create_dir(&folder)?;
    fs::write(folder.join("file.txt"), "needle")?;
    let options =
        SearchOptions { folder_scope: Some(folder.clone()), ..SearchOptions::literal("needle") };
    let plan = vsr_workspace::preview_replacements(std::slice::from_ref(&root), &options, "done")?;
    assert_eq!(plan.changes.len(), 1);
    fs::rename(&folder, &other)?;
    std::os::unix::fs::symlink(&other, &folder)?;
    assert!(search_workspace(&root, &options).is_err());
    let result = plan.apply(None)?;
    assert_eq!(result.files_modified, 0);
    assert!(matches!(result.results[0].outcome, ReplaceFileOutcome::Error(_)));
    assert_eq!(fs::read_to_string(other.join("file.txt"))?, "needle");
    Ok(())
}

#[test]
fn replace_rechecks_new_siblings_on_files_and_parent_directories() -> vsr_workspace::Result<()> {
    let temp = TempDir::new()?;
    let root = temp.path().canonicalize()?;
    fs::create_dir(root.join("generated"))?;
    for path in ["first.js", "second.js", "generated/third.js", "fourth.js"] {
        fs::write(root.join(path), "edit_this\r\n")?;
    }
    fs::write(root.join("fourth.ts"), "initial")?;
    let options = SearchOptions {
        sibling_exclude_globs: vec![
            ("*.js".into(), "$(basename).ts".into()),
            ("generated".into(), ".built".into()),
        ],
        ..SearchOptions::literal("edit_this")
    };
    let plan = vsr_workspace::preview_replacements(std::slice::from_ref(&root), &options, "done")?;
    assert_eq!(plan.changes.len(), 3);
    fs::write(root.join("first.ts"), "new")?;
    fs::write(root.join(".built"), "new")?;
    fs::remove_file(root.join("fourth.ts"))?;
    let result = plan.apply(None)?;
    assert_eq!(result.files_modified, 1);
    assert_eq!(result.results.len(), 3);
    assert_eq!(
        result
            .results
            .iter()
            .filter(
                |r| matches!(&r.outcome, ReplaceFileOutcome::Error(s) if s.contains("new sibling"))
            )
            .count(),
        2
    );
    assert_eq!(fs::read(root.join("second.js"))?, b"done\r\n");
    for file in ["first.js", "generated/third.js", "fourth.js"] {
        assert_eq!(fs::read(root.join(file))?, b"edit_this\r\n");
    }
    Ok(())
}
