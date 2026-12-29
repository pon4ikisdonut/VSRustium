use super::*;
use crate::tasks::{task_config, Group, Picker, Workspace, PLATFORM};
use serde_json::{json, Value};
use std::fs;
use std::time::SystemTime;
use vsr_workspace::task_matcher::FileLocation;

fn plan(root: &Path, matcher: Value, cwd: &str) -> Arc<Plan> {
    fs::create_dir_all(root.join(".vscode")).unwrap();
    let content = json!({
        "version": "2.0.0",
        "tasks":[{"type":"process","label":"build","command":"not-executed",
            "options":{"cwd":cwd},"problemMatcher":matcher}]
    });
    fs::write(root.join(".vscode/tasks.json"), content.to_string()).unwrap();
    let workspace = Workspace {
        folders: vec![(root.to_owned(), "Project".into())],
        workspace_file: None,
        file: None,
        route: None,
    };
    Picker::load(&workspace, Group::All, || false).unwrap().preview.unwrap()
}

fn raw(text: &str) -> Output {
    Output { bytes: text.as_bytes().to_owned(), complete: true, overflow: false }
}

#[test]
fn cwd_relative_and_absolute_diagnostics_stay_inside_the_selected_root() {
    use FileLocation::*;
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let root = parent.join("folder");
    fs::create_dir_all(root.join("build")).unwrap();
    let file = root.join("unit.c");
    let sibling = parent.join("other.c");
    fs::write(&file, "int main;\n").unwrap();
    fs::write(&sibling, "secret").unwrap();
    let task = plan(&root, json!("$gcc"), "build");
    let scope = Scope::new(&task, 0).unwrap();
    assert_eq!(scope.resolve("../unit.c", Auto), Some(file.clone()));
    assert_eq!(scope.resolve("unit.c", Workspace), Some(file.clone()));
    assert_eq!(scope.resolve(file.to_str().unwrap(), Absolute), Some(file.clone()));
    let host = crate::tasks::variables::command_path(&file).unwrap();
    assert_eq!(scope.resolve(&host, Auto), Some(file.clone()));
    for name in [
        "../../other.c",
        sibling.to_str().unwrap(),
        "..",
        "../.git/config",
        "file:///etc/passwd",
        "//invalid-host/share",
        "unit.c:stream",
        "missing",
        "a\0b",
        "x\ny",
    ] {
        assert_eq!(scope.resolve(name, Auto), None, "{name:?}");
    }
    assert!(scope.resolve("unit.c", Absolute).is_none());
    assert!(scope.resolve(&host, Workspace).is_none());
    let other = plan(&root, json!("$gcc"), "..");
    assert!(Scope::new(&other, 0).is_none());
    assert!(!scope.current(&task, 0));
}

#[cfg(unix)]
#[test]
fn links_and_special_files_never_become_task_navigation_targets() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let root = parent.join("folder");
    fs::create_dir(&root).unwrap();
    fs::write(parent.join("hidden"), "private").unwrap();
    symlink(parent.join("hidden"), root.join("linked.c")).unwrap();
    symlink(&parent, root.join("alias")).unwrap();
    let task = plan(&root, json!("$gcc"), ".");
    let scope = Scope::new(&task, 0).unwrap();
    assert!(scope.resolve("linked.c", FileLocation::Auto).is_none());
    assert!(scope.resolve("alias/hidden", FileLocation::Auto).is_none());
}

#[test]
fn custom_problem_results_are_deduplicated_checked_and_isolated_from_test_explorer() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let file = root.join("source file.txt");
    fs::write(&file, "first\nsecond").unwrap();
    let matcher = json!({
        "source":"VSRustium Test Explorer",
        "pattern":{"regexp":r"^(.+)\|([0-9]+)\|(.+)$","file":1,"line":2,"message":3}
    });
    let task = plan(&root, matcher, ".");
    let scope = Scope::new(&task, 0).unwrap();
    let output = raw("source file.txt|2|failure\nsource file.txt|2|failure\nsource file.txt|3|bad row\n../wrong|1|no\n");
    let result = Report::default().scan(&task, 0, scope, output).unwrap();
    let group = &result.groups[&file];
    assert_eq!(group.diagnostics.len(), 1);
    assert!(owns(&group.diagnostics[0]));
    assert_ne!(group.diagnostics[0].source.as_deref(), Some("VSRustium Test Explorer"));
    assert_eq!(group.diagnostics[0].range.start.line, 1);
    assert!(result.warning.is_some());
}

#[test]
fn multiline_requires_unbroken_output_from_one_step_and_checks_each_path() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let root = parent.join("folder");
    fs::create_dir(&root).unwrap();
    let file = root.join("имя.txt");
    fs::write(&file, "first\nsecond").unwrap();
    fs::write(parent.join("outside.txt"), "not part of this task").unwrap();
    let matcher = json!({"pattern":[
        {"regexp":"^file (.+)$","file":1},
        {"regexp":"^([0-9]+):(.+)$","line":1,"message":2,"loop":true}
    ]});
    let task = plan(&root, matcher, ".");
    let scan = |report: Report, output| {
        report.scan(&task, 0, Scope::new(&task, 0).unwrap(), output).unwrap()
    };
    let mut broken = raw("");
    let oversized = vec![b'x'; vsr_workspace::task_matcher::MAX_LINE + 1];
    for gap in [b"".as_slice(), b"\r", b"\x1b[0m", b"\xff", b"\0", &oversized] {
        broken.bytes.extend_from_slice("file имя.txt\n".as_bytes());
        broken.bytes.extend_from_slice(gap);
        broken.bytes.extend_from_slice(b"\n1:orphan\n");
    }
    broken.bytes.extend_from_slice("file имя.txt\n2:truncated".as_bytes());
    broken.complete = false;
    let report = scan(Report::default(), broken);
    assert!(report.groups.is_empty());
    let report = scan(report, raw(
        "1:orphan\nfile ../outside.txt\n1:outside\nfile имя.txt\r\n2:ok\r\n2:ok\n3:bad row\n1:last",
    ));
    assert_eq!(report.groups.len(), 1);
    let list = &report.groups[&file].diagnostics;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].message, "ok");
    assert_eq!(list[1].message, "last");
    assert!(report.warning.unwrap().contains("out-of-folder"));
}

#[test]
fn changed_oversized_binary_and_out_of_range_sources_are_skipped() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let file = root.join("changed.c");
    fs::write(&file, "first\nsecond").unwrap();
    fs::write(root.join("binary.c"), b"one\0two").unwrap();
    fs::File::create(root.join("large.c")).unwrap().set_len(2 * 1024 * 1024 + 1).unwrap();
    let task = plan(&root, json!("$gcc"), ".");
    let scope = Scope::new(&task, 0).unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(60))
        .unwrap();
    let out = raw(
        "changed.c:1: error: changed\nbinary.c:1: error: binary\nlarge.c:1: error: oversized\n",
    );
    let report = Report::default().scan(&task, 0, scope, out).unwrap();
    assert!(report.groups.is_empty() && report.warning.is_some());
}

#[test]
fn supported_overrides_and_unsupported_matchers_preserve_the_review_gate() {
    let defaults = json!({"problemMatcher":"$gcc"});
    let mut definition = json!({"label":"build","problemMatcher":"$tsc"});
    definition[PLATFORM] = json!({"problemMatcher":[]});
    let resolved = task_config(&defaults, &definition, PLATFORM).unwrap();
    assert_eq!(resolved["problemMatcher"], json!([]));
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let unsupported = plan(&root, json!("$tsc-watch"), ".");
    assert!(unsupported.steps[0].matcher.is_err());
    let workspace = Workspace {
        folders: vec![(root, "Project".into())],
        workspace_file: None,
        file: None,
        route: None,
    };
    let picker = Picker::load(&workspace, Group::All, || false).unwrap();
    assert!(picker.approved().is_none());
}
