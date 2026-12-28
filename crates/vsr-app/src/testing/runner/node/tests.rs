use super::*;
use crate::testing::Provider;
use std::fs;
use std::time::Duration;

fn available() -> bool {
    let result = std::process::Command::new("node")
        .args([
            "-p",
            "const [major, minor] = process.versions.node.split('.').map(Number); \
             (major > 22 || major === 22 && minor >= 18) && Boolean(process.features.typescript)",
        ])
        .output();
    let usable = result
        .as_ref()
        .is_ok_and(|r| r.status.success() && String::from_utf8_lossy(&r.stdout).trim() == "true");
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() == Ok("1") {
        assert!(usable, "Expected Node.js 22.18+ with type stripping: {result:?}");
    }
    usable
}

fn runner(root: &Path) -> Runner {
    Runner {
        root: root.to_owned(),
        provider: Provider::Node,
        in_container: false,
        route: None,
        python: String::new(),
    }
}

async fn execute(root: &Path, action: Action) -> Report {
    let (_tx, rx) = oneshot::channel();
    runner(root).run(action, rx).await
}

fn id(file: &str, suite: &[&str], name: &str) -> TestId {
    TestId {
        target: Target::Node {
            file: file.into(),
            suite: suite.iter().map(|s| s.to_string()).collect(),
        },
        name: name.into(),
    }
}

#[tokio::test]
async fn discovery_is_static_bounded_and_ignores_unrelated_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = r#"const {describe,it} = require('node:test');
require('node:fs').writeFileSync('executed','bad');
describe('outer', () => {
    describe('inner', () => {
        it("a [1] / 👀", () => {});
        it.skip('can\'t', () => {});
        it('computed ' + 2, () => {});
    });
});
"#;
    fs::write(root.join("ok.test.cjs"), source).unwrap();
    fs::write(root.join("helper.js"), source).unwrap();
    fs::write(
        root.join("other.test.js"),
        "// import test from 'node:test';\ntest('unrelated', () => {});",
    )
    .unwrap();
    fs::write(root.join("big.test.js"), format!("{source}{}", " ".repeat(1024 * 1024))).unwrap();
    for name in ["node_modules", "target", ".git"] {
        let folder = root.join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("skip.test.js"), source).unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("ok.test.cjs"), root.join("skip.test.js")).unwrap();

    let report = execute(root, Action::Discover).await;
    assert_eq!(report.status, "Finished", "{}", report.output);
    assert!(!root.join("executed").exists());
    assert_eq!(report.tests.len(), 2, "{:?}", report.tests.keys());
    let found = &report.tests[&id("ok.test.cjs", &["outer", "inner"], "a [1] / 👀")];
    assert_eq!(found.status, Status::Ready);
    assert_eq!(found.source.as_ref().unwrap().line, 5);
    assert!(report.tests.contains_key(&id("ok.test.cjs", &["outer", "inner"], "can't")));
    assert!(report.output.contains("Skipped 1"));
}

#[tokio::test]
async fn ambiguous_or_stale_names_cannot_broaden_the_selection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let name = "ambiguous.test.cjs";
    fs::write(
        root.join(name),
        r#"const {describe,it} = require('node:test');
require('node:fs').writeFileSync('executed','bad');
it('same', () => {});
describe('suite', () => it('same', () => {}));
"#,
    )
    .unwrap();
    let selected = Action::Selected(vec![id(name, &[], "same")]);
    let ambiguous = execute(root, selected.clone()).await;
    assert_eq!(ambiguous.status, "Could not run tests");
    assert!(ambiguous.output.contains("cannot isolate"));
    fs::write(root.join(name), "throw new Error('stale');").unwrap();
    let stale = execute(root, selected).await;
    assert_eq!(stale.status, "Could not run tests");
    assert!(stale.output.contains("changed"));
    assert!(!root.join("executed").exists());
}

#[tokio::test]
async fn invalid_colliding_or_duplicate_paths_cannot_start_a_node_selection() {
    let temp = tempfile::tempdir().unwrap();
    let file = "ambiguous.test.cjs";
    fs::write(
        temp.path().join(file),
        r#"const test = require('node:test');
require('node:fs').writeFileSync('executed','bad');
test('repeat', () => {});
test('repeat', () => {});
"#,
    )
    .unwrap();
    for ids in [
        vec![id(file, &[], "")],
        vec![id(file, &[" "], "child")],
        vec![id(file, &[], "a\nb")],
        vec![id(file, &[], "a b"), id(file, &["a"], "b")],
        vec![id(file, &[], "repeat")],
    ] {
        let run = execute(temp.path(), Action::Selected(ids)).await;
        assert_eq!(run.status, "Could not run tests", "{}", run.output);
        assert!(run.tests.is_empty() && !temp.path().join("executed").exists());
    }
}

#[tokio::test]
async fn runtime_duplicates_block_selection_across_identical_rescans() {
    if !available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let file = "generated.test.cjs";
    let duplicate = id(file, &[], "same");
    let ids = std::slice::from_ref(&duplicate);
    for first_fails in [true, false] {
        fs::write(
            root.join(file),
            format!(
                "const {{test}} = require('node:test');\n\
                 for (const i of [1,2]) test('same', () => {{ if ({first_fails} && i===1) throw Error('first'); }});\n"
            ),
        )
        .unwrap();
        let run = execute(&root, Action::All).await;
        assert_eq!(run.tests.len(), 1, "{}", run.output);
        assert!(validate_known(ids, &run.tests).is_err());
        let prior = if first_fails { Status::Failed } else { Status::Passed };
        assert_eq!(run.tests[&duplicate].status, prior);
        let scan =
            || discovery::scan(&root, &Arc::new(AtomicBool::new(false)), &BTreeSet::new()).unwrap();
        let mut index = scan();
        index.carry_results(&root, run.tests);
        assert!(validate_known(ids, &index.tests).is_err());
        fs::write(root.join(file), "const {test} = require('node:test'); test('same', () => {});")
            .unwrap();
        let mut changed = scan();
        changed.carry_results(&root, index.tests);
        assert!(changed.tests.contains_key(&duplicate));
        assert!(validate_known(ids, &changed.tests).is_ok());
    }
}

#[tokio::test]
async fn selected_same_and_nested_group_ignore_dynamic_leaf_and_suite_aliases() {
    if !available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let file = "selection with spaces.test.cjs";
    fs::write(
        root.join(file),
        r#"const {test, describe, it} = require('node:test');
const mark = name => () => require('node:fs').appendFileSync('ran',name+';');
test('same', mark('root'));
describe('generated', () => it('sa'+'me', mark('wrong')));
describe('sa'+'me', () => it('child', mark('wrong')));
describe('api group', () => {
    it('a [b+c]', mark('first'));
    describe('deep suite', () => it('second | .*', mark('second')));
});
describe('hidden', () => it('api group '+'a [b+c]', mark('wrong')));
describe('api group deep suite '+'second | .*', () => it('child', mark('wrong')));
"#,
    )
    .unwrap();
    let top = id(file, &[], "same");
    let run = execute(&root, Action::Selected(vec![top.clone()])).await;
    assert_eq!(run.status, "Finished", "{}", run.output);
    assert_eq!(run.tests.len(), 1);
    assert_eq!(run.tests[&top].status, Status::Passed);
    assert_eq!(fs::read_to_string(root.join("ran")).unwrap(), "root;");
    let group = vec![
        id(file, &["api group"], "a [b+c]"),
        id(file, &["api group", "deep suite"], "second | .*"),
    ];
    let run = execute(&root, Action::Selected(group.clone())).await;
    assert_eq!(run.status, "Finished", "{}", run.output);
    assert_eq!(run.tests.len(), 2);
    assert!(group.iter().all(|id| run.tests[id].status == Status::Passed));
    assert_eq!(fs::read_to_string(root.join("ran")).unwrap(), "root;first;second;");
}

#[tokio::test]
async fn node_runs_nested_javascript_and_typescript_and_reruns_failures() {
    if !available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let js = "имя & one.test.cjs";
    let ts = "other.spec.mts";
    fs::write(
        root.join(js),
        r#"const {describe, it, test} = require('node:test');
const fs=require('node:fs');
describe('parent', () => {
    describe('nested', () => {
        it('same [a+b] / 👀', () => console.log('only nested'));
        it('second', () => {});
        it.skip('skip', () => {});
    });
    it('same [a+b] / 👀', () => {
        if (!fs.existsSync('fixed')) throw new Error('failed JS');
    });
});
for (const n of [1, 2]) test('dynamic ' + n, () => {});
"#,
    )
    .unwrap();
    fs::write(
        root.join(ts),
        r#"import {describe,it} from 'node:test';
import {existsSync} from 'node:fs';
const message: string = 'failed TS';
describe('parent', () => {
    it('same [a+b] / 👀', () => {
        if(!existsSync('fixed')) throw new Error(message);
    });
});
"#,
    )
    .unwrap();
    let nested = id(js, &["parent", "nested"], "same [a+b] / 👀");
    let second = id(js, &["parent", "nested"], "second");
    let skip = id(js, &["parent", "nested"], "skip");
    let first = id(js, &["parent"], "same [a+b] / 👀");
    let other = id(ts, &["parent"], "same [a+b] / 👀");
    let discovery = execute(root, Action::Discover).await;
    assert_eq!(discovery.tests.len(), 5, "{}", discovery.output);
    assert_eq!(discovery.tests[&other].source.as_ref().unwrap().line, 5);

    let one = execute(root, Action::Selected(vec![nested.clone()])).await;
    assert_eq!(one.status, "Finished", "{}", one.output);
    assert_eq!(one.tests.len(), 1);
    assert_eq!(one.tests[&nested].status, Status::Passed);
    assert!(one.tests[&nested].node_revision.is_some());
    assert!(one.output.contains("only nested"));
    let group =
        execute(root, Action::Selected(vec![nested.clone(), second.clone(), skip.clone()])).await;
    assert_eq!(group.status, "Finished", "{}", group.output);
    assert_eq!(group.tests.len(), 3);
    assert_eq!(group.tests[&skip].status, Status::Skipped);
    assert_eq!(group.tests[&second].status, Status::Passed);

    let all = execute(root, Action::All).await;
    assert_eq!(all.status, "Failed", "{}", all.output);
    assert_eq!(all.tests.len(), 7, "{:?}\n{}", all.tests.keys(), all.output);
    assert_eq!(all.tests[&id(js, &[], "dynamic 2")].status, Status::Passed);
    assert_eq!(all.tests[&first].failed_at().unwrap().line, 10);
    assert_eq!(all.tests[&other].failed_at().unwrap().line, 6);
    assert!(all.tests[&other].failed_at().unwrap().path.ends_with(ts));
    assert!(all.output.contains("failed JS") && all.output.contains("failed TS"));
    fs::write(root.join("fixed"), "").unwrap();
    let failed = all
        .tests
        .iter()
        .filter(|(_, c)| c.status == Status::Failed)
        .map(|(id, _)| id.clone())
        .collect();
    let rerun = execute(root, Action::Selected(failed)).await;
    assert_eq!(rerun.status, "Finished", "{}", rerun.output);
    assert_eq!(rerun.tests.len(), 2);
    assert_eq!(rerun.tests[&first].status, Status::Passed);
    assert_eq!(rerun.tests[&other].status, Status::Passed);
    assert!(!rerun.output.contains("only nested"));
    let stale = execute(root, Action::Selected(vec![id(js, &[], "missing")])).await;
    assert_eq!(stale.status, "No result");
    assert!(stale.tests.is_empty());
}

#[tokio::test]
async fn dynamically_generated_node_failures_survive_a_static_scan_and_rerun() {
    if !available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let file = "generated.test.cjs";
    fs::write(
        root.join(file),
        r#"const test = require('node:test');
const fs = require('node:fs');
for (const n of [1, 2]) test('case ' + n, () => {
    if (n === 2 && !fs.existsSync('fixed')) throw new Error('generated failure');
});
"#,
    )
    .unwrap();
    let first = id(file, &[], "case 1");
    let second = id(file, &[], "case 2");
    let report = execute(&root, Action::All).await;
    assert_eq!(report.status, "Failed", "{}", report.output);
    let mut index =
        discovery::scan(&root, &Arc::new(AtomicBool::new(false)), &BTreeSet::new()).unwrap();
    assert!(index.tests.is_empty());
    assert_eq!(index.carry_results(&root, report.tests), 0);
    assert_eq!(index.tests[&first].status, Status::Passed);
    assert_eq!(index.tests[&second].status, Status::Failed);
    assert_eq!(index.tests[&second].failure.as_ref().unwrap().message, "generated failure");
    assert_eq!(index.tests[&second].failed_at().unwrap().line, 4);
    fs::write(root.join("fixed"), "").unwrap();
    let rerun = execute(&root, Action::Selected(vec![second.clone()])).await;
    assert_eq!(rerun.status, "Finished", "{}", rerun.output);
    assert_eq!(rerun.tests.len(), 1);
    assert_eq!(rerun.tests[&second].status, Status::Passed);
    assert_eq!(rerun.tests[&second].node_revision.as_ref(), index.files.get(file));
}

#[test]
fn sidebar_runs_direct_and_nested_children_of_the_selected_node_suite() {
    use crate::testing::{poll, tests::click, Action, Explorer, VsrAppState};
    use std::sync::Mutex;
    if !available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let file = "services.test.cjs";
    fs::write(
        root.join(file),
        r#"const {describe, it} = require('node:test');
const fs = require('node:fs');
describe('api', () => {
    it('ping', () => fs.writeFileSync('ping', ''));
    describe('users', () => it('create', () => fs.writeFileSync('create', '')));
});
describe('api › users', () => it('create', () => fs.writeFileSync('sibling', '')));
"#,
    )
    .unwrap();
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    app.workspace_root = Some(root.clone());
    let report = app.runtime.block_on(execute(&root, Action::Discover));
    assert_eq!(report.tests.len(), 3, "{}", report.output);
    let mut model =
        Explorer { provider: Provider::Node, trusted: true, ..Explorer::new(root.clone()) };
    model.auto.enabled = false;
    model.receive(Action::Discover, report);
    let ctx = egui::Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let stored = Arc::new(Mutex::new(model));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    click(&ctx, &mut app, "api (2)");
    click(&ctx, &mut app, "Run Group");
    let start = std::time::Instant::now();
    while stored.lock().unwrap().pending.is_some() {
        assert!(start.elapsed() < Duration::from_secs(15));
        poll(&mut app, &ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    let model = stored.lock().unwrap();
    assert_eq!(model.status, "Finished", "{}", model.output);
    assert_eq!(model.tests[&id(file, &["api"], "ping")].status, Status::Passed);
    assert_eq!(model.tests[&id(file, &["api", "users"], "create")].status, Status::Passed);
    assert_eq!(model.tests[&id(file, &["api › users"], "create")].status, Status::Ready);
    assert!(root.join("ping").is_file() && root.join("create").is_file());
    assert!(!root.join("sibling").exists());
}

#[tokio::test]
async fn cancellation_interrupts_node_tests() {
    if !available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("slow.test.cjs"),
        r#"const test = require('node:test');
test('slow',async () => {
    require('node:fs').writeFileSync('started','');
    await new Promise(resolve=>setTimeout(resolve,60000));
});
"#,
    )
    .unwrap();
    let (tx, rx) = oneshot::channel();
    let task = tokio::spawn(runner(root).run(Action::All, rx));
    tokio::time::timeout(Duration::from_secs(15), async {
        while !root.join("started").is_file() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    tx.send(()).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(10), task).await.unwrap().unwrap();
    assert_eq!(report.status, "Cancelled");
    assert!(report.tests.is_empty());
}
