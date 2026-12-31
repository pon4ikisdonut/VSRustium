mod live;

use super::*;
use crate::testing::{Runner, Source, Status, TestId};
use serde_json::Value;
use std::fs;

fn review(root: &Path) -> Review {
    Review {
        root: root.to_owned(),
        scoped: false,
        controller: Arc::new(
            serde_json::from_value(json!({
                "id":"math", "label":"Arithmetic", "serial":1,
                "profiles":[
                    {"serial":2,"label":"Check","coverage":false,"isDefault":true},
                    {"serial":3,"label":"Measure","coverage":true,"isDefault":false,"tag":"fast"}
                ]
            }))
            .unwrap(),
        ),
        expected: BTreeMap::new(),
        sources: BTreeMap::new(),
        generation: None,
        profile: None,
        coverage: false,
    }
}

fn validate(plan: Review, value: Value) -> Result<Report> {
    plan.validate(serde_json::from_value(value)?, || false)
}

fn entry(file: &Path) -> Value {
    json!({
        "ids":["suite","test"], "labels":["Group","Pass"], "status":"ready",
        "source":{"path":file,"line":2}, "profiles":[2,3]
    })
}

#[test]
fn adapter_manual_save_requires_a_fresh_complete_catalog_with_stable_identity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let file = root.join("examples.txt");
    fs::write(&file, "first\nsecond\nthird")?;
    let selected = entry(&file);
    let mut sibling = selected.clone();
    sibling["ids"][0] = json!("sibling");
    let initial = validate(review(&root), json!({"generation":2,"items":[selected,sibling]}))?;
    let same = |generation: u32, rows: Value| -> Result<bool> {
        let next = validate(review(&root), json!({"generation":generation, "items":rows}))?;
        Ok(on_save::same_catalog(
            initial.adapter_index.as_ref().unwrap(),
            &initial.tests,
            next.adapter_index.as_ref().unwrap(),
            &next.tests,
        ))
    };
    fs::write(&file, "edited\nsecond\nthird")?;
    assert!(same(3, json!([sibling, selected]))?);
    assert!(!same(2, json!([selected, sibling]))?);
    assert!(!same(3, json!([selected]))?);
    for (field, value) in [
        ("/ids/0", json!("changed")),
        ("/labels/0", json!("changed")),
        ("/source/line", json!(1)),
        ("/profiles", json!([2])),
    ] {
        let mut changed = sibling.clone();
        *changed.pointer_mut(field).unwrap() = value;
        assert!(!same(3, json!([selected, changed]))?, "{field}");
    }
    Ok(())
}

#[test]
fn tagged_only_profiles_bind_to_serials_and_complete_test_paths() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let registrations = json!({
        "id":"runner","label":"Runner","serial":1,
        "profiles":[
            {"serial":2,"label":"Check","coverage":false,"isDefault":false,"tag":"slow"},
            {"serial":3,"label":"Check","coverage":false,"isDefault":true,"tag":"fast"},
            {"serial":4,"label":"Check","coverage":true,"isDefault":false,"tag":"fast"}
        ]
    });
    let controller = Arc::new(serde_json::from_value::<Controller>(registrations)?);
    let mut binding = Binding::new(controller.clone());
    let mut plan = review(&root);
    plan.controller = controller;
    let report = validate(
        plan,
        json!({"generation":10, "items":[
            {"ids":["one","x"],"labels":["Same","X"],"status":"ready","profiles":[3,4]},
            {"ids":["two","x"],"labels":["Same","X"],"status":"ready","profiles":[2]},
            {"ids":["three","x"],"labels":["Same","X"],"status":"ready","profiles":[]}
        ]}),
    )?;
    binding.index = report.adapter_index;
    assert_eq!(binding.profile(false).unwrap().serial, 3);
    assert_eq!(binding.profile(true).unwrap().serial, 4);
    assert_eq!(binding.count(false), 1);
    assert_eq!(binding.count(true), 1);
    for id in report.tests.keys() {
        let Target::Extension { parents, .. } = &id.target else { unreachable!() };
        assert_eq!(binding.allows(id, false), parents[0] == "one");
        assert_eq!(binding.allows(id, true), parents[0] == "one");
    }
    Ok(())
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
    let large = root.join("large.txt");
    fs::File::create(&large)?.set_len(4 * 1024 * 1024 + 1)?;
    let mut oversized = entry(&large);
    oversized["source"]["line"] = json!(1);
    assert!(discover(json!([oversized])).is_err_and(|e| e.to_string().contains("4 MiB")));
    let mut scoped = review(&root);
    scoped.scoped = true;
    let mut missing = good.clone();
    missing["source"] = Value::Null;
    assert!(validate(scoped, json!({"generation":2,"items":[missing]})).is_err());
    assert!(discover(json!([good, good])).is_err());
    assert!(discover(json!(vec![good.clone(); 2049])).is_err());
    for (key, bad) in [
        ("ids", json!(["suite"])),
        ("ids", json!(["suite", ""])),
        ("ids", json!(["suite", "a\nb"])),
        ("ids", json!(["suite", "x".repeat(513)])),
        ("labels", json!(["suite", ""])),
        ("profiles", json!([2, 2])),
        ("profiles", json!([3])),
        ("profiles", json!([2, 4])),
        ("profiles", Value::Null),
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
        profile: Some(3),
        coverage: true,
        ..review(&root)
    };
    let mut item = entry(&file);
    item.as_object_mut().unwrap().remove("profiles");
    item["status"] = json!("passed");
    let data = json!({"generation":2, "profile":3, "items":[item], "coverage":[
        {"path":file,"lines":[[1,false],[1,true],[3,false]]}
    ]});
    let mut result = validate(plan(), data.clone())?;
    assert_eq!(result.tests[&id].status, Status::Passed);
    let mut panel = crate::testing::coverage::Panel::default();
    panel.generated(result.coverage.take(), "");
    assert!(panel.measured_file(Path::new("input")));
    for (pointer, replacement) in [
        ("/generation", json!(3)),
        ("/profile", json!(2)),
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
