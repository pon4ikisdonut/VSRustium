use super::*;
use crate::testing::Runner;

fn setup(root: &Path) -> Result<(VsrAppState, Context, Arc<Mutex<Explorer>>)> {
    let mut state = app(root)?;
    state.active_view = crate::state::ActivityView::Testing;
    let (ctx, stored) = sidebar(root, Provider::Node);
    let runner = Runner {
        root: root.to_owned(),
        provider: Provider::Node,
        python: String::new(),
        in_container: false,
        route: None,
    };
    let (_tx, rx) = oneshot::channel();
    let discovery = state.runtime.block_on(runner.run(Action::Discover, rx));
    assert_eq!(discovery.status, "Finished", "{}", discovery.output);
    {
        let mut model = stored.lock().unwrap();
        model.auto.enabled = false;
        model.python.clear();
        model.receive(Action::Discover, discovery);
    }
    Ok((state, ctx, stored))
}

#[test]
fn trust_route_duplicate_stale_and_ambiguous_node_selections_never_execute() -> Result<()> {
    let (_dir, root) = fixture()?;
    let file = root.join("identity.test.cjs");
    let code = r#"const {describe, it} = require('node:test');
require('node:fs').writeFileSync('executed', 'bad');
it('same', () => {});
it('duplicate', () => {});
it('duplicate', () => {});
describe('sub', () => it('same', () => {}));
it('exact', () => {});
"#;
    fs::write(&file, code)?;
    let (mut state, ctx, stored) = setup(&root)?;
    click(&ctx, &mut state, "exact");
    click(&ctx, &mut state, "Run with Coverage");
    {
        let mut model = stored.lock().unwrap();
        assert!(model.pending.is_none() && Selection::capture(&model, &state).is_err());
        model.trusted = true;
        let plan = Arc::new(Selection::capture(&model, &state).unwrap());
        model.in_container = true;
        model.start(&state, &ctx, Action::Coverage(plan.clone()));
        assert!(model.pending.is_none() && eligible(&model, &state).is_err());
        model.in_container = false;
        let id = &plan.ids[0];
        let old = model.tests.get_mut(id).unwrap().node_revision.take();
        assert!(!plan.current(&model, &state));
        model.tests.get_mut(id).unwrap().node_revision = old;
        assert!(plan.current(&model, &state));
    }
    click(&ctx, &mut state, "same");
    assert!(Selection::capture(&stored.lock().unwrap(), &state).is_err());
    click(&ctx, &mut state, "duplicate");
    click(&ctx, &mut state, "Run with Coverage");
    wait_for_run(&ctx, &mut state, &stored);
    assert!(stored.lock().unwrap().output.contains("duplicate names"));
    click(&ctx, &mut state, "exact");
    fs::write(&file, code.replace("'bad'", "'new'"))?;
    click(&ctx, &mut state, "Run with Coverage");
    wait_for_run(&ctx, &mut state, &stored);
    let model = stored.lock().unwrap();
    assert_eq!(model.status, "Could not run tests", "{}", model.output);
    assert!(model.output.contains("changed"));
    assert!(model.coverage.report.is_none() && model.history.is_empty());
    assert!(!root.join("executed").exists());
    Ok(())
}

#[test]
fn live_node_coverage_selects_one_test_then_its_nested_group_in_one_run_each() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    for (ext, imports, signature) in [
        ("cjs", "const {describe,it}=require('node:test');\nconst {appendFileSync:mark}=require('node:fs');\nconst {choose}=require('./subject.cjs');", "exports.choose = function(value)"),
        ("mts", "import {describe,it} from 'node:test';\nimport {appendFileSync as mark} from 'node:fs';\nimport {choose} from './subject.mts';", "export function choose(value: boolean): boolean"),
    ] {
        let (_dir, root) = fixture()?;
        let relative = format!("subject.{ext}");
        let file = root.join(format!("тест & api.test.{ext}"));
        let source = root.join(&relative);
        let script = r#"mark('runs', 'x');
describe('api', () => {
    it('exact [a+b]', () => { mark('log','1'); choose(true); });
    describe('nested', () => {
        it('other', () => {
            mark('log','2');
            if (!choose(false)) throw new Error('selected failure');
        });
    });
});
describe('sibling', () => it('exact [a+b]', () => mark('wrong','!')));
describe('unlisted', () => it('api '+'exact [a+b]', () => mark('wrong','!')));
describe('api '+'nested other', () => it('hidden', () => mark('wrong','!')));
"#;
        let test = format!("{imports}\n{script}").replace('\n', "\r\n");
        let subject = format!("{signature} {{\r\n  if (value) {{\r\n    return true;\r\n  }}\r\n  return false;\r\n}}\r\n");
        fs::write(&file, &test)?;
        fs::write(&source, &subject)?;
        fs::write(root.join(DEFAULT_REPORT), "leave this report alone")?;
        let (mut state, ctx, stored) = setup(&root)?;
        stored.lock().unwrap().trusted = true;
        click(&ctx, &mut state, "exact [a+b]");
        click(&ctx, &mut state, "Run with Coverage");
        wait_for_run(&ctx, &mut state, &stored);
        {
            let model = stored.lock().unwrap();
            assert_eq!(model.status, "Finished", "{}", model.output);
            let chosen = model.tree.selected_test().unwrap();
            assert_eq!(model.tests[chosen].status, Status::Passed);
            assert_eq!(model.tests[chosen].source.as_ref().unwrap().line, 6);
            assert_eq!(model.tests.values().filter(|c| c.status == Status::Ready).count(), 2);
            let report = model.coverage.report.as_ref().unwrap_or_else(|| panic!("{:?}\n{}", model.coverage.error, model.output));
            let module = report.files.iter().find(|f| f.relative == Path::new(&relative)).unwrap();
            assert_eq!(module.missed, [5]);
            assert!(state.workspace_diagnostics.is_empty());
        }
        assert_eq!(fs::read_to_string(root.join("runs"))?, "x");
        assert_eq!(fs::read_to_string(root.join("log"))?, "1");
        click(&ctx, &mut state, "Clear");
        click(&ctx, &mut state, "api (2)");
        click(&ctx, &mut state, "Run with Coverage");
        wait_for_run(&ctx, &mut state, &stored);
        {
            let model = stored.lock().unwrap();
            assert_eq!(model.status, "Failed", "{}", model.output);
            assert_eq!(model.tree.selected_ids().len(), 2);
            assert_eq!(model.history.len(), 2);
            assert_eq!(model.tree.failed.len(), 1);
            let failed = &model.tests[&model.tree.failed[0]];
            assert_eq!(failed.failed_at().unwrap().line, 10);
            assert_eq!(failed.failed_at().unwrap().path, file);
            assert!(failed.node_revision.is_some());
            assert!(model.output.contains("selected failure"));
            assert_eq!(state.workspace_diagnostics[&file].len(), 1);
            let report = model.coverage.report.as_ref().unwrap();
            let module = report.files.iter().find(|f| f.relative == Path::new(&relative)).unwrap();
            assert!(module.missed.is_empty(), "{module:?}");
            assert!(matches!(&model.last, Some(Action::Selected(ids)) if ids == &model.tree.selected_ids()));
        }
        assert_eq!(fs::read_to_string(root.join("runs"))?, "xx");
        assert_eq!(fs::read_to_string(root.join("log"))?, "112");
        assert!(!root.join("wrong").exists());
        assert_eq!(fs::read_to_string(root.join(DEFAULT_REPORT))?, "leave this report alone");
        assert_eq!(fs::read_to_string(&file)?, test);
        assert_eq!(fs::read_to_string(&source)?, subject);
        state.test_watch.changed(&[source]);
        assert!(stored.lock().unwrap().coverage.report.is_none());
    }
    Ok(())
}

#[test]
fn live_node_coverage_ignores_dynamic_aliases_of_a_top_level_test() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let (_dir, root) = fixture()?;
    fs::write(
        root.join("same.test.cjs"),
        r#"const {test,describe,it} = require('node:test');
const mark = require('./mark.cjs');
test('same',mark('root'));
describe('dynamic',()=>it('sa'+'me',mark('wrong')));
describe('sa'+'me',()=>it('child',mark('wrong')));
"#,
    )?;
    fs::write(
        root.join("mark.cjs"),
        "module.exports = name => () => require('node:fs').appendFileSync('ran',name+';');\n",
    )?;
    let (mut state, ctx, stored) = setup(&root)?;
    stored.lock().unwrap().trusted = true;
    click(&ctx, &mut state, "same");
    click(&ctx, &mut state, "Run with Coverage");
    wait_for_run(&ctx, &mut state, &stored);
    let model = stored.lock().unwrap();
    assert_eq!(model.status, "Finished", "{}", model.output);
    assert!(model.coverage.report.is_some(), "{:?}", model.coverage.error);
    assert_eq!(model.tests.len(), 1);
    assert_eq!(model.tests[model.tree.selected_test().unwrap()].status, Status::Passed);
    assert_eq!(fs::read_to_string(root.join("ran"))?, "root;");
    Ok(())
}

#[test]
fn live_node_coverage_rejects_mapped_typescript_and_cancels_without_publishing() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let (_dir, root) = fixture()?;
    let script = r#"import test from 'node:test';
import {writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {value} from './mapped.mts';
test('mapped', () => { throw new Error(value()); });
test('slow', async () => {
    writeFileSync('started', tmpdir());
    await new Promise(resolve => setTimeout(resolve, 15000));
    writeFileSync('finished', 'unexpected');
});
"#;
    fs::write(root.join("mapped.test.mts"), script)?;
    fs::write(root.join("mapped.mts"), "export function value(): string { return 'actual failure'; }\n//# sourceMappingURL=missing.map\n")?;
    let (mut state, ctx, stored) = setup(&root)?;
    stored.lock().unwrap().trusted = true;
    click(&ctx, &mut state, "mapped");
    click(&ctx, &mut state, "Run with Coverage");
    wait_for_run(&ctx, &mut state, &stored);
    {
        let model = stored.lock().unwrap();
        assert_eq!(model.status, "Failed", "{}", model.output);
        assert_eq!(model.tree.failed.len(), 1);
        assert!(model.output.contains("actual failure"));
        assert!(model.coverage.report.is_none());
        assert!(
            model.coverage.error.as_deref().is_some_and(|s| s.contains("source maps")),
            "{:?}",
            model.coverage.error
        );
    }
    click(&ctx, &mut state, "slow");
    click(&ctx, &mut state, "Run with Coverage");
    let start = Instant::now();
    let scratch = loop {
        if let Ok(path) = fs::read_to_string(root.join("started")) {
            if !path.is_empty() {
                break std::path::PathBuf::from(path);
            }
        }
        assert!(start.elapsed() < Duration::from_secs(12), "Node test did not start");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(!scratch.starts_with(&root));
    assert!(scratch.file_name().unwrap().to_string_lossy().starts_with("vsrustium-coverage-"));
    click(&ctx, &mut state, "Cancel");
    wait_for_run(&ctx, &mut state, &stored);
    let model = stored.lock().unwrap();
    assert_eq!(model.status, "Cancelled", "{}", model.output);
    assert_eq!(model.history.len(), 1);
    assert!(!model.coverage.generated && model.coverage.report.is_none());
    assert!(!root.join("finished").exists());
    assert!(!scratch.exists());
    Ok(())
}
