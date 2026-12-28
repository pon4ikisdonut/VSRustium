mod live;

use super::*;
use crate::testing::{Runner, Source, Status, TestId};
use serde_json::Value;
use std::fs;

fn review(root: &Path) -> Review {
    Review {
        root: root.to_owned(),
        controller: Arc::new(
            serde_json::from_value(json!({
                "id":"math", "label":"Arithmetic", "serial":1,
                "run":{"serial":2, "label":"Check"}
            }))
            .unwrap(),
        ),
        expected: BTreeMap::new(),
        sources: BTreeMap::new(),
        generation: None,
        coverage: false,
    }
}

fn validate(plan: Review, value: Value) -> Result<Report> {
    plan.validate(serde_json::from_value(value)?, || false)
}

fn entry(file: &Path) -> Value {
    json!({
        "ids":["suite","test"], "labels":["Group","Pass"], "status":"ready",
        "source":{"path":file,"line":2}
    })
}

#[test]
fn registration_limits_duplicates_and_unsafe_sources_are_rejected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?.join("project");
    fs::create_dir(&root)?;
    let file = root.join("source.txt");
    fs::write(&file, "a\r\nb\rc\n🚀")?;
    let outside = dir.path().join("outside");
    fs::write(&outside, "outside\n")?;
    let good = entry(&file);
    let discover = |rows: Value| validate(review(&root), json!({"generation":2, "items":rows}));
    let report = discover(json!([good]))?;
    assert_eq!(report.tests.len(), 1);
    assert!(discover(json!([good, good])).is_err());
    assert!(discover(json!(vec![good.clone(); 2049])).is_err());
    for (key, bad) in [
        ("ids", json!(["suite"])),
        ("ids", json!(["suite", ""])),
        ("ids", json!(["suite", "a\nb"])),
        ("ids", json!(["suite", "x".repeat(513)])),
        ("labels", json!(["suite", ""])),
        ("status", json!("passed")),
        ("source", json!({"path":file,"line":0})),
        ("source", json!({"path":file,"line":5})),
        ("source", json!({"path":"source.txt","line":1})),
        ("source", json!({"path":outside,"line":1})),
        ("source", json!({"path":root.join("../outside"),"line":1})),
    ] {
        let mut row = good.clone();
        row[key] = bad;
        assert!(discover(json!([row])).is_err(), "{row}");
    }
    #[cfg(unix)]
    {
        let link = root.join("link");
        std::os::unix::fs::symlink(&outside, &link)?;
        assert!(discover(json!([entry(&link)])).is_err());
    }
    Ok(())
}

#[test]
fn generation_exact_selection_and_line_coverage_are_independent_checks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let file = root.join("input");
    fs::write(&file, "first\nsecond\nthird")?;
    let id = TestId {
        target: Target::Extension {
            controller: "math".into(),
            parents: vec!["suite".to_owned()].into(),
        },
        name: "test".into(),
    };
    let initial = validate(review(&root), json!({"generation":2, "items":[entry(&file)]}))?;
    let index = initial.adapter_index.unwrap();
    let plan = || Review {
        expected: BTreeMap::from([(id.clone(), Some(Source { path: file.clone(), line: 2 }))]),
        sources: index.sources.clone(),
        generation: Some(2),
        coverage: true,
        ..review(&root)
    };
    let mut item = entry(&file);
    item["status"] = json!("passed");
    let data = json!({"generation":2, "items":[item], "coverage":[
        {"path":file,"lines":[[1,false],[1,true],[3,false]]}
    ]});
    let mut result = validate(plan(), data.clone())?;
    assert_eq!(result.tests[&id].status, Status::Passed);
    let mut panel = crate::testing::coverage::Panel::default();
    panel.generated(result.coverage.take(), "");
    assert!(panel.measured_file(Path::new("input")));
    for (pointer, replacement) in [
        ("/generation", json!(3)),
        ("/items", json!([])),
        ("/items/0/ids/1", json!("other")),
        ("/items/0/source/line", json!(3)),
        ("/items/0/status", json!("failed")),
    ] {
        let mut bad = data.clone();
        *bad.pointer_mut(pointer).unwrap() = replacement;
        assert!(validate(plan(), bad).is_err(), "{pointer}");
    }
    let mut invalid_coverage = data.clone();
    invalid_coverage["coverage"][0]["lines"][0][0] = json!(4);
    let report = validate(plan(), invalid_coverage)?;
    assert_eq!(report.tests[&id].status, Status::Passed);
    assert!(report.coverage.unwrap().is_err());
    fs::write(&file, "first\nSECOND\nthird")?;
    assert!(validate(plan(), data).is_err());
    Ok(())
}

#[tokio::test]
async fn an_extension_provider_cannot_fall_through_to_a_local_runner() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (_cancel, signal) = oneshot::channel();
    let report = Runner {
        root: root.path().into(),
        provider: Provider::Extension,
        in_container: false,
        route: None,
        python: "unused".into(),
    }
    .run(Action::All, signal)
    .await;
    assert_eq!(report.status, "Could not run tests");
    assert!(report.output.contains("approved extension host"));
    Ok(())
}
