use super::*;
use vsr_editor::Cursor;

const MANIFEST: &str = "[package]\nname='fixture'\nversion='0.1.0'\nedition='2021'\n";
const LIB: &str = "#[cfg(test)] mod cases;\n";
const TESTS: &str = "\u{feff}// 🚀 λ\r\nmod a { #[test] fn same() { std::fs::write(\"first\", \"ok\").unwrap(); } } mod b { #[test] fn same() { std::fs::write(\"second\", \"ok\").unwrap(); } }\r\n";
const LIST: &str = "cases::a::same: test\ncases::b::same: test\n";

fn project(root: &Path) {
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(root.join("src/lib.rs"), LIB).unwrap();
    fs::write(root.join("src/cases.rs"), TESTS).unwrap();
}

fn listing(root: &Path, doc: bool, pin: bool) -> Report {
    listing_kind(root, doc, pin, "lib")
}

fn listing_kind(root: &Path, doc: bool, pin: bool, kind: &str) -> Report {
    listing_from(root, root, doc, pin, kind)
}

fn listing_from(active: &Path, root: &Path, doc: bool, pin: bool, kind: &str) -> Report {
    let source = match kind {
        "bin" => "src/main.rs",
        "test" => "tests/fixture.rs",
        _ => "src/lib.rs",
    };
    let metadata = serde_json::json!({
        "workspace_root": root,
        "packages": [{
            "name": "fixture", "id": "fixture@0.1.0", "manifest_path": root.join("Cargo.toml"),
            "targets": [{
                "name": "fixture", "kind": [kind], "src_path": root.join(source),
                "test": true, "doctest": doc
            }]
        }]
    });
    let mut report = Report { status: "Finished", ..Report::default() };
    for target in cargo::targets(&metadata.to_string(), active, false).unwrap() {
        let text = if target.is_doc() { "src/cases.rs - (line 1): test\n" } else { LIST };
        assert!(cargo::parse(&Arc::new(target), text, true, &mut report.tests));
    }
    cargo::locate(active, &mut report.tests, pin);
    report
}

#[cfg(any(windows, unix))]
#[test]
fn cargo_metadata_can_spell_the_workspace_differently_but_cannot_hide_a_link_inside() {
    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("CargoFixture");
    fs::create_dir(&project_dir).unwrap();
    let active = project_dir.canonicalize().unwrap();
    project(&active);
    #[cfg(unix)]
    let alias = {
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&active, &alias).unwrap();
        alias
    };
    #[cfg(windows)]
    let alias = {
        let alias = temp.path().join("cargofixture");
        if !alias.exists() {
            return; // A case-sensitive directory has no case-folded alias.
        }
        alias
    };
    assert_eq!(alias.canonicalize().unwrap(), active);
    let report = listing_from(&active, &alias, false, true, "lib");
    assert_eq!(report.tests.len(), 2);
    for case in report.tests.values() {
        assert_eq!(case.source.as_ref().unwrap().path, active.join("src/cases.rs"));
        assert!(case.cargo_catalog.as_ref().unwrap().unchanged(&active));
    }
    #[cfg(unix)]
    {
        let source = active.join("src/lib.rs");
        let sibling = active.join("src/other.rs");
        fs::rename(&source, &sibling).unwrap();
        std::os::unix::fs::symlink(sibling, source).unwrap();
        let report = listing_from(&active, &alias, false, true, "lib");
        assert!(report.tests.values().all(|c| c.source.is_none() && c.cargo_catalog.is_none()));
    }
}

fn place(state: &mut VsrAppState, marker: &str) {
    let doc = state.active_doc_mut().unwrap();
    let text = doc.buffer.text();
    doc.cursors = vec![Cursor::collapsed(text[..text.find(marker).unwrap()].chars().count())];
}

#[test]
fn cargo_file_and_cursor_require_the_complete_unfiltered_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    project(&root);
    let (mut state, mut model) = opened(&root, "src/cases.rs", Provider::Rust);
    model.tree.filter = "@failed".into();
    assert!(current::Plan::capture(&model, &state).is_err());
    model.receive(Action::Discover, listing(&root, false, false));
    assert!(current::Plan::capture(&model, &state).is_err());
    model.receive(Action::Discover, listing(&root, true, true));
    assert!(current::Plan::capture(&model, &state).is_err());
    model.receive(Action::Discover, listing(&root, false, true));
    let plan = current::Plan::capture(&model, &state).unwrap();
    assert_eq!(plan.selection.ids.len(), 2);
    plan.verify().unwrap();
    for (marker, name) in
        [("#[test]", "cases::a::same"), ("first", "cases::a::same"), ("second", "cases::b::same")]
    {
        place(&mut state, marker);
        let plan = current::Plan::at_cursor(&model, &state).unwrap();
        plan.verify().unwrap();
        assert_eq!(plan.selection.ids.len(), 1);
        assert_eq!(&*plan.selection.ids[0].name, name);
        assert_eq!(plan.cursor.unwrap().line, 2);
    }
    for marker in ["🚀", "mod b", " } mod b"] {
        place(&mut state, marker);
        assert!(current::Plan::at_cursor(&model, &state).is_err());
    }
    place(&mut state, "first");
    state.active_doc_mut().unwrap().add_cursor_char(0);
    assert!(current::Plan::at_cursor(&model, &state).is_err());
    place(&mut state, "first");
    model.trusted = false;
    assert!(current::Plan::capture(&model, &state).is_err());
    model.trusted = true;
    model.in_container = true;
    assert!(current::Plan::at_cursor(&model, &state).is_err());
    model.in_container = false;
    model.tests.pop_last();
    assert!(current::Plan::at_cursor(&model, &state).is_err());
    model.receive(Action::Discover, listing(&root, false, true));
    assert!(!plan.current(&model, &state));
    model.tests.values_mut().next().unwrap().source.as_mut().unwrap().line = 1;
    assert!(current::Plan::capture(&model, &state).is_err());
}

#[test]
fn cargo_rejects_stale_modules_manifests_dirty_tabs_and_changed_selection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    project(&root);
    let (mut state, mut model) = opened(&root, "src/cases.rs", Provider::Rust);
    model.receive(Action::Discover, listing(&root, false, true));
    place(&mut state, "first");
    let mut plan = current::Plan::at_cursor(&model, &state).unwrap();
    let mut other = current::Plan::capture(&model, &state).unwrap();
    std::mem::swap(&mut plan.selection, &mut other.selection);
    assert!(plan.verify().is_err());
    assert!(other.verify().is_err());
    let plan = Arc::new(current::Plan::at_cursor(&model, &state).unwrap());
    for (file, original) in [("src/lib.rs", LIB), ("src/cases.rs", TESTS), ("Cargo.toml", MANIFEST)]
    {
        fs::write(root.join(file), format!("{original}\n")).unwrap();
        assert!(plan.verify().is_err());
        let report = state.runtime.block_on(run(&root, Provider::Rust, Action::File(plan.clone())));
        assert_eq!(report.status, "Could not run tests", "{}", report.output);
        assert!(report.output.contains("changed"), "{}", report.output);
        fs::write(root.join(file), original).unwrap();
    }
    state.open_file(&root.join("src/lib.rs")).unwrap();
    state.active_doc_mut().unwrap().insert_text("unsaved");
    state.open_file(&plan.path).unwrap();
    assert!(!plan.current(&model, &state));
    assert!(current::Plan::capture(&model, &state).is_err());
    state.active_doc_mut().unwrap().insert_text("dirty");
    assert!(current::Plan::at_cursor(&model, &state).is_err());
}

#[test]
fn cargo_rejects_nonstandard_or_ambiguous_test_declarations() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    project(&root);
    let (state, mut model) = opened(&root, "src/cases.rs", Provider::Rust);
    for lib in [
        "#[path = \"other.rs\"] mod cases;",
        "#[cfg_attr(test, path = \"other.rs\")] mod cases;",
        "#![test_runner(other)] mod cases;",
        "mod cases; #[test] fn missing() {}",
        "mod cases; mod cases;",
        "mod cases { mod a { #[tokio::test] fn same() {} } }",
        "include!(\"cases.rs\");",
    ] {
        fs::write(root.join("src/lib.rs"), lib).unwrap();
        model.receive(Action::Discover, listing(&root, false, true));
        assert!(model.tests.values().all(|c| c.cargo_catalog.is_none()), "{lib}");
        assert!(current::Plan::capture(&model, &state).is_err());
    }
    fs::write(root.join("src/lib.rs"), LIB).unwrap();
    for replacement in ["", "#[tokio::test]", "/* #[test] */", "#[test] #[test]"] {
        fs::write(root.join("src/cases.rs"), TESTS.replacen("#[test]", replacement, 1)).unwrap();
        let report = listing(&root, false, true);
        assert!(report.tests.values().all(|c| c.cargo_catalog.is_none()), "{replacement}");
    }
    fs::write(root.join("src/cases.rs"), TESTS).unwrap();
    fs::write(root.join("Cargo.toml"), format!("{MANIFEST}[lib]\nharness = false")).unwrap();
    model.receive(Action::Discover, listing(&root, false, true));
    assert!(current::Plan::capture(&model, &state).is_err());
}

#[test]
fn cargo_harness_checks_only_the_selected_target_with_decoded_toml_keys() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    project(&root);
    fs::write(root.join("src/main.rs"), LIB).unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(root.join("tests/fixture.rs"), LIB).unwrap();
    fs::write(root.join("tests/cases.rs"), TESTS).unwrap();
    for (kind, top, tail, allowed) in [
        ("lib", "", "# harness = false\ndescription = 'C:\\tools\\harness'", true),
        ("lib", "", "[lib]\nharness = true\n[[bench]]\nname = 'speed'\nharness = false", true),
        ("lib", "lib = { path = 'src/lib.rs', 'harness' = true }", "", true),
        ("lib", r#""l\u0069b" = { "h\u0061rness" = false }"#, "", false),
        ("lib", "", "[lib]\n'harness' = 'true'", false),
        ("lib", "", "[lib]\nharness = true\nharness = false", false),
        ("bin", "", "[[bin]]\nname = 'neighbor'\nharness = false", true),
        ("bin", "", "[[bin]]\nname = 'fixture'\nharness = false", false),
        ("bin", r#"bin = [{ "n\u0061me" = "fixt\u0075re", harness = false }]"#, "", false),
        ("bin", "", "[[bin]]\nname='fixture'\n[[bin]]\nname='fixture'", false),
        ("bin", "", "[[bin]]\nname='neighbor'\npath='src/main.rs'\nharness=false", false),
        (
            "test",
            "test = [{ name='fixture', harness=true }, { name='other', harness=false }]",
            "",
            true,
        ),
        ("test", "", "[[test]]\nname='fixture'\npath='tests/wrong.rs'", false),
        ("test", "", "[[test]]\npath='tests/fixture.rs'\nharness=false", false),
        ("test", "", "[['test']]\nname='fixture'\n\"harn\\u0065ss\"=false", false),
    ] {
        let text = format!("{top}\n{MANIFEST}{tail}\n");
        fs::write(root.join("Cargo.toml"), &text).unwrap();
        let report = listing_kind(&root, false, true, kind);
        assert_eq!(report.tests.len(), 2);
        assert!(
            report.tests.values().all(|c| c.cargo_catalog.is_some() == allowed),
            "{kind}: {text}"
        );
    }
}

#[test]
fn cargo_libtest_accepts_standard_test_options_and_lints_without_losing_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    project(&root);
    fs::write(
        root.join("src/lib.rs"),
        "#![deny(unsafe_code)]\n#[allow(dead_code)]\n#[cfg(test)] mod cases;\n",
    )
    .unwrap();
    let tests = TESTS
        .replace("mod a", "#[warn(unused, clippy::all,)] mod a")
        .replacen(
            "#[test]",
            r#"#[allow(unused, reason = "a, b")] #[test] #[should_panic(expected = "boom \"λ\"")]"#,
            1,
        )
        .replace("mod b { #[test]", r##"mod b { #[test] #[ignore = r#"slow ... ok"#]"##);
    fs::write(root.join("src/cases.rs"), tests).unwrap();
    let (mut state, mut model) = opened(&root, "src/cases.rs", Provider::Rust);
    model.receive(Action::Discover, listing(&root, false, true));
    let file = current::Plan::capture(&model, &state).unwrap();
    assert_eq!(file.selection.ids.len(), 2);
    file.verify().unwrap();
    for (marker, expected) in [
        ("boom", "cases::a::same"),
        ("first", "cases::a::same"),
        ("slow", "cases::b::same"),
        ("second", "cases::b::same"),
    ] {
        place(&mut state, marker);
        let plan = current::Plan::at_cursor(&model, &state).unwrap();
        plan.verify().unwrap();
        assert_eq!(plan.selection.ids.len(), 1);
        assert_eq!(&*plan.selection.ids[0].name, expected);
    }
}

#[test]
fn cargo_libtest_rejects_nonliteral_options_unknown_attributes_and_macros() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    project(&root);
    for attr in [
        r#"#[should_panic(message = "boom")]"#,
        r#"#[should_panic(expected = "boom", extra = "bad")]"#,
        r#"#[should_panic(expected = concat!("x", "y"))]"#,
        r#"#[ignore = include_str!("reason.txt")]"#,
        r#"#[ignore = b"bytes"]"#,
        r#"#[ignore = "a" + "b"]"#,
        r#"#[tool::ignore = "slow"]"#,
        r#"#[allow(my_macro!())]"#,
        r#"#[allow(dead_code, reason = reason!())]"#,
        r#"#[thing::warn(dead_code)]"#,
        r#"#[cfg_attr(test, ignore = "slow")]"#,
    ] {
        let text = TESTS.replacen("#[test]", &format!("#[test] {attr}"), 1);
        fs::write(root.join("src/cases.rs"), text).unwrap();
        let report = listing(&root, false, true);
        assert!(report.tests.values().all(|c| c.cargo_catalog.is_none()), "{attr}");
    }
}

#[test]
fn cargo_libtest_preserves_exact_names_and_rejects_duplicate_listings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    project(&root);
    let discovery = listing(&root, false, true);
    let first = discovery.tests.keys().next().unwrap();
    let Target::Cargo(target) = &first.target else { unreachable!() };
    let mut cases = Cases::new();
    assert!(cargo::parse(target, "test cases::a::same - should panic ... ok\n", false, &mut cases));
    assert_eq!(cases[first].status, Status::Passed);
    let mut cases = Cases::new();
    assert!(cargo::parse(
        target,
        "test cases::a::same ... ignored, wait ... ok\n",
        false,
        &mut cases
    ));
    assert_eq!(cases[first].status, Status::Skipped);
    assert!(!cargo::parse(target, &LIST.repeat(2), true, &mut Cases::new()));
}

#[test]
fn cargo_libtest_live_standard_attributes_keep_cursor_isolated_and_ignored_tests_skipped() {
    if std::env::var("VSRUSTIUM_TEST_CARGO").as_deref() != Ok("1") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    project(&root);
    fs::write(
        root.join("src/cases.rs"),
        r#"
        #[test]
        #[should_panic(expected = "boom")]
        fn expected() { panic!("boom"); }
        #[test]
        #[ignore = "slow ... ok"]
        fn ignored() { std::fs::write("wrong", "no").unwrap(); }
        #[allow(unused)]
        #[test]
        fn neighbor() { std::fs::write("next", "yes").unwrap(); }
    "#,
    )
    .unwrap();
    let (mut state, mut model) = opened(&root, "src/cases.rs", Provider::Rust);
    let report = state.runtime.block_on(run(&root, Provider::Rust, Action::Discover));
    assert_eq!(report.status, "Finished", "{}", report.output);
    model.receive(Action::Discover, report);
    place(&mut state, "boom");
    let one = current::Plan::at_cursor(&model, &state).unwrap();
    let file = current::Plan::capture(&model, &state).unwrap();
    for (plan, count) in [(one, 1), (file, 3)] {
        let report =
            state.runtime.block_on(run(&root, Provider::Rust, Action::File(Arc::new(plan))));
        assert_eq!(report.status, "Finished", "{}", report.output);
        assert_eq!(report.tests.len(), count);
        for (id, case) in &report.tests {
            let expected =
                if &*id.name == "cases::ignored" { Status::Skipped } else { Status::Passed };
            assert_eq!(case.status, expected, "{}", report.output);
        }
        assert!(!root.join("wrong").exists());
        assert_eq!(root.join("next").exists(), count == 3);
    }
}

#[test]
fn cargo_libtest_commands_isolate_identical_modules_targets_and_packages() {
    if std::env::var("VSRUSTIUM_TEST_CARGO").as_deref() != Ok("1") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("cargo workspace");
    fs::create_dir(&root).unwrap();
    project(&root);
    fs::write(root.join("Cargo.toml"), format!("{MANIFEST}[lib]\nharness=true\n[[bench]]\nname='speed'\ntest=false\nharness=false\n[workspace]\nmembers=['other']\n"))
        .unwrap();
    fs::create_dir(root.join("benches")).unwrap();
    fs::write(root.join("benches/speed.rs"), "fn main() { panic!(\"wrong target\"); }").unwrap();
    fs::create_dir_all(root.join("other/src")).unwrap();
    fs::write(root.join("other/Cargo.toml"), MANIFEST.replace("fixture", "other")).unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    let wrong =
        r#"mod cases { mod a { #[test] fn same() { std::fs::write("wrong", "no").unwrap(); } } }"#;
    for path in ["other/src/lib.rs", "tests/neighbor.rs"] {
        fs::write(root.join(path), wrong).unwrap();
    }
    let (mut state, mut model) = opened(&root, "src/cases.rs", Provider::Rust);
    let report = state.runtime.block_on(run(&root, Provider::Rust, Action::Discover));
    assert_eq!(report.status, "Finished", "{}", report.output);
    assert_eq!(
        report.tests.keys().filter(|id| &*id.name == "cases::a::same").count(),
        3,
        "{}",
        report.output
    );
    model.tree.filter = "@failed".into();
    model.receive(Action::Discover, report);
    let ctx = egui::Context::default();
    let stored = Arc::new(Mutex::new(model));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    place(&mut state, "first");
    for (command, count) in [("testing.runAtCursor", 1), ("testing.runCurrentFile", 2)] {
        crate::actions::execute_command(&mut state, &ctx, command);
        assert!(matches!(state.overlay, Overlay::Testing));
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        while stored.lock().unwrap().pending.is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
            poll(&mut state, &ctx);
        }
        let model = stored.lock().unwrap();
        assert_eq!(model.status, "Finished", "{}", model.output);
        assert_eq!(model.history.len(), count, "{}", model.output);
        assert_eq!(model.tree.filter, "@failed");
        assert_eq!(model.tests.values().filter(|c| c.status == Status::Passed).count(), count);
        assert!(matches!(&model.last, Some(Action::File(p)) if p.selection.ids.len() == count));
        assert!(root.join("first").exists());
        assert_eq!(root.join("second").exists(), count == 2);
        assert!(!root.join("wrong").exists());
        assert!(!root.join("other/wrong").exists());
    }
}
