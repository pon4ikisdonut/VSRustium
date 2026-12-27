use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use vsr_core::AppPaths;
use vsr_workspace::{
    atomic_write, create_dir, create_file, delete_entry, fuzzy_filter_files, index_workspace_files,
    read_file_locked, read_modify_write_locked, rename_entry, search_workspace, DeleteConfirmation,
    FileTree, GlobFilter, RecentWorkspaces, SearchOptions, WatchEventKind, WorkspaceError,
    WorkspaceWatcher,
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
    let mut watcher =
        WorkspaceWatcher::start(dir.path(), Duration::from_millis(80)).expect("start watcher");

    let target = dir.path().join("watched.txt");
    fs::write(&target, "hello watcher").expect("write watched");

    let batch = tokio::time::timeout(Duration::from_secs(3), watcher.recv())
        .await
        .expect("watcher timeout")
        .expect("watcher channel open");

    assert!(batch.iter().any(|ev| {
        ev.path.file_name() == target.file_name()
            && matches!(ev.kind, WatchEventKind::Created | WatchEventKind::Modified)
    }));
}
