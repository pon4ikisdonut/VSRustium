use super::*;
use crate::testing::history::compare::{key, Comparison, Origin, KEY_BUDGET};
use Status::{Failed, Passed, Skipped};

fn results(rows: &[(&str, Status)]) -> Report {
    let mut report = Report {
        status: if rows.iter().any(|(_, s)| *s == Failed) { "Failed" } else { "Finished" },
        ..Report::default()
    };
    for &(name, status) in rows {
        report.tests.insert(id(name), Case { status, ..Case::default() });
    }
    report
}

#[test]
fn narrow_sidebar_selects_a_baseline_filters_transitions_and_returns_to_saved_results() -> Result<()>
{
    let (_temp, root, mut state) = fixture()?;
    let mut model = Explorer { provider: Provider::Python, ..Explorer::new(root) };
    let first = [("alpha", Passed), ("beta", Failed), ("other", Passed)];
    let latest = [("alpha", Failed), ("beta", Passed), ("other", Passed)];
    model.receive(Action::All, results(&first));
    model.receive(Action::All, results(&latest));
    model.receive(Action::All, results(&latest));
    let (ctx, stored) = sidebar(model);
    click(&ctx, &mut state, "History");
    click(&ctx, &mut state, "#1");
    click(&ctx, &mut state, "Changed only");
    let output = frame(&ctx, &mut state, vec![]);
    let text = labels(&output);
    for label in [
        "3 compared · 2 changed",
        "Regression",
        "Fixed",
        "2 of 3 saved results",
        "#1 Passed → Failed",
    ] {
        assert!(text.contains(&label), "{label} missing in {text:?}");
    }
    assert!(!text.contains(&"other"));
    click(&ctx, &mut state, "Failed only");
    let output = frame(&ctx, &mut state, vec![]);
    assert!(labels(&output).contains(&"1 of 3 saved results"));
    click(&ctx, &mut state, "#2");
    let output = frame(&ctx, &mut state, vec![]);
    assert!(labels(&output).contains(&"No matching saved tests."));
    click(&ctx, &mut state, "Off");
    let output = frame(&ctx, &mut state, vec![]);
    let text = labels(&output);
    assert!(!text.contains(&"Changed only") && text.contains(&"1 of 3 saved results"));
    click(&ctx, &mut state, "Failed only");
    let output = frame(&ctx, &mut state, vec![]);
    assert!(labels(&output).contains(&"3 of 3 saved results"));
    click(&ctx, &mut state, "#1");
    click(&ctx, &mut state, "Changed only");
    let older = stored.lock().unwrap().history.runs[1].title();
    click(&ctx, &mut state, &older);
    let output = frame(&ctx, &mut state, vec![]);
    let text = labels(&output);
    assert!(!text.contains(&"Changed only") && text.contains(&"3 of 3 saved results"));
    let model = stored.lock().unwrap();
    assert!(model.pending.is_none() && !model.trusted && model.history.len() == 3);
    assert!(matches!(model.last, Some(Action::All)));
    assert_eq!(model.tests[&id("alpha")].status, Failed);
    Ok(())
}

#[test]
fn only_reported_pairs_count_even_when_runs_are_partial_or_history_omits_rows() {
    let mut model = Explorer { provider: Provider::Pytest, ..Explorer::default() };
    let first = [("lost", Failed), ("missing", Failed), ("skip", Failed), ("fix", Failed)];
    model.receive(Action::All, results(&first));
    let next = [("skip", Skipped), ("fix", Passed), ("new", Failed)];
    let ids = ["skip", "fix", "new", "missing"].map(id);
    model.receive(Action::Selected(ids.into()), Report { incomplete: true, ..results(&next) });
    let runs = &model.history.runs;
    let c = Comparison::new(&runs[0], &runs[1]).unwrap();
    assert_eq!((c.paired, c.changed, c.regressions, c.fixed, c.unpaired_base), (2, 2, 0, 1, 2));
    assert!(c.partial);
    assert!(Comparison::new(&runs[1], &runs[0]).is_none());
    assert!(Comparison::new(&runs[0], &runs[0]).is_none());
    let mut report = results(&[("skip", Passed), ("missing", Passed)]);
    for i in 0..MAX_ROWS {
        report.tests.insert(id(&format!("a{i}")), Case { status: Passed, ..Case::default() });
    }
    model.receive(Action::All, report);
    let runs = &model.history.runs;
    let c = Comparison::new(&runs[0], &runs[2]).unwrap();
    assert!(c.partial && c.paired == 0 && c.fixed == 0 && c.unpaired_base == 4);
}

#[test]
fn matching_uses_complete_structured_ids_and_ignores_ambiguous_results() {
    let mut model = Explorer { provider: Provider::Python, ..Explorer::default() };
    let prefix = "⚙".repeat(MAX_LABEL);
    let a = format!("{prefix}a");
    let b = format!("{prefix}b");
    let mut report = results(&[(&a, Failed), (&b, Passed), ("duplicate", Failed)]);
    report.tests.get_mut(&id("duplicate")).unwrap().python_duplicate = true;
    model.receive(Action::All, report);
    model.receive(Action::All, results(&[(&b, Failed), ("duplicate", Passed)]));
    let runs = &model.history.runs;
    assert_eq!(runs[0].rows[0].name, runs[1].rows[1].name);
    let c = Comparison::new(&runs[0], &runs[1]).unwrap();
    assert_eq!((c.paired, c.regressions, c.fixed), (1, 1, 0));
    let node = |file: &str, suite: &[&str]| TestId {
        target: Target::Node {
            file: file.into(),
            suite: suite.iter().map(|s| s.to_string()).collect::<Vec<_>>().into(),
        },
        name: "test".into(),
    };
    let single = node("a.js", &["a › b"]);
    let case = Case { status: Passed, ..Case::default() };
    let mut budget = KEY_BUDGET;
    let digest = key(&single, &case, None, &mut budget).unwrap();
    for other in [node("b.js", &["a › b"]), node("a.js", &["a", "b"])] {
        assert_ne!(digest, key(&other, &case, None, &mut budget).unwrap());
    }
    let duplicate = Case { node_duplicate: true, status: Passed, ..Case::default() };
    assert!(key(&single, &duplicate, None, &mut budget).is_none());
    assert!(key(&single, &case, Some(&duplicate), &mut budget).is_none());
    budget = 1;
    assert!(key(&single, &case, None, &mut budget).is_none());
    model.receive(Action::Selected(vec![id("x"), id("x")]), results(&[("x", Passed)]));
    assert!(model.history.runs[0].origin.is_none());
}

#[test]
fn adapter_label_changes_do_not_override_stable_leaf_and_parent_ids() {
    let adapter = |parent: &str, name: &str| TestId {
        target: Target::Extension {
            controller: "controller".into(),
            parents: vec![parent.to_owned()].into(),
        },
        name: name.into(),
    };
    let exact = adapter("suite-a", "one");
    let mut case = Case {
        status: Passed,
        adapter_labels: Some(vec!["Suite".into(), "Same label".into()].into()),
        ..Case::default()
    };
    let mut budget = KEY_BUDGET;
    let expected = key(&exact, &case, None, &mut budget).unwrap();
    for other in [adapter("suite-b", "one"), adapter("suite-a", "two")] {
        assert_eq!(case.label(&other), case.label(&exact));
        assert_ne!(expected, key(&other, &case, None, &mut budget).unwrap());
    }
    case.adapter_labels = Some(vec!["Renamed".into(), "Changed".into()].into());
    case.status = Failed;
    assert_eq!(expected, key(&exact, &case, None, &mut budget).unwrap());
}

#[test]
fn same_names_do_not_pair_across_folders_runners_or_reloaded_controllers() {
    let mut model = Explorer { provider: Provider::Python, ..Explorer::new("one".into()) };
    let first = results(&[("test", Failed)]);
    let next = results(&[("test", Passed)]);
    let mut base = Run::capture(&model, &Action::All, &first).unwrap();
    let check = |model: &Explorer| {
        let mut run = Run::capture(model, &Action::All, &next).unwrap();
        run.number = 2;
        Comparison::new(&run, &base).is_some()
    };
    assert!(check(&model));
    model.root = "two".into();
    assert!(!check(&model));
    model.root = "one".into();
    model.provider = Provider::Pytest;
    assert!(!check(&model));
    model.provider = Provider::Python;
    model.in_container = true;
    assert!(!check(&model));
    model.in_container = false;
    model.python = "other".into();
    assert!(!check(&model));
    let controller = || -> Arc<crate::host::adapters::Controller> {
        Arc::new(
            serde_json::from_value(serde_json::json!({
                "id":"runner","label":"A","serial":1,"profiles":[]
            }))
            .unwrap(),
        )
    };
    let first = controller();
    let second = controller();
    let origin = |ctl: &Arc<_>, serial| Some(Origin::Adapter(Arc::downgrade(ctl), serial));
    base.provider = Provider::Extension;
    base.origin = origin(&first, 2);
    let mut run = Run::capture(&model, &Action::All, &next).unwrap();
    run.number = 2;
    run.provider = Provider::Extension;
    run.origin = origin(&first, 2);
    assert!(run.accepts(&base));
    run.origin = origin(&first, 3);
    assert!(!run.accepts(&base));
    run.origin = origin(&second, 2);
    assert!(!run.accepts(&base));
}
