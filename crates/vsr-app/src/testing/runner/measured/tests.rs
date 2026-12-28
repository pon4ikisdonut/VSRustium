use super::*;
use crate::testing::{Status, TestId};
use std::io::Write;
use tokio::process::Command;

#[test]
fn node_results_require_exact_suite_file_line_and_revision_even_if_coverage_fails() -> io::Result<()>
{
    use sha2::{Digest, Sha256};
    use std::sync::Arc;
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    let content = "const test = require('node:test');\ntest('one', () => {});\n";
    let file = root.join("sample.test.cjs");
    std::fs::write(&file, content)?;
    let id = TestId {
        name: "one".into(),
        target: Target::Node {
            file: "sample.test.cjs".into(),
            suite: vec!["api".to_string()].into(),
        },
    };
    let selection = coverage::Selection {
        root: root.clone(),
        provider: Provider::Node,
        python: String::new(),
        ids: vec![id.clone()],
        locations: BTreeMap::new(),
        adapter_index: None,
        node: Some(coverage::NodeSource {
            file: "sample.test.cjs".into(),
            revision: Arc::new(Sha256::digest(content).into()),
            lines: BTreeMap::from([(id.clone(), 2)]),
        }),
    };
    let read = |event: &str| {
        let (_dir, mut output) = private_report(&root)?;
        write!(output, "{event}\n\nVSR-LCOV\nVSR-ERROR:\"source mismatch\"\nVSR-END\n")?;
        collect(output, &selection, || false)
    };
    let event = r#"{"suite":["api"],"name":"one","status":"failed","source":{"path":"sample.test.cjs","line":2},"failure":{"message":"expected failure","source":{"path":"sample.test.cjs","line":3}}}"#;
    let data = read(event)?;
    assert_eq!(data.tests[&id].status, Status::Failed);
    assert_eq!(data.tests[&id].failed_at().unwrap().line, 3);
    assert_eq!(data.coverage.unwrap().unwrap_err(), "source mismatch");
    for bad in [
        format!("{event}\n{event}"),
        event.replace("api", "other"),
        event.replace("one", "wrong"),
        event.replace("sample.test.cjs", "sub/sample.test.cjs"),
        event.replace("\"line\":2", "\"line\":1"),
        event.replace("failed", "ready"),
    ] {
        assert!(read(&bad).is_err(), "{bad}");
    }
    std::fs::write(file, content.replace("one", "two"))?;
    assert!(read(event).is_err());
    Ok(())
}

#[test]
fn reports_use_unique_private_directories_and_reject_substituted_sources() -> io::Result<()> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    std::fs::write(root.join("test.py"), "assert True\n")?;
    let selection = coverage::Selection {
        root: root.clone(),
        provider: Provider::Python,
        python: "unused".into(),
        ids: vec![TestId { name: "test".into(), target: Target::Python }],
        locations: BTreeMap::from([("test".into(), (PathBuf::from("test.py"), 1))]),
        node: None,
        adapter_index: None,
    };
    let (directory, _file) = private_report(&root)?;
    assert!(!directory.path().starts_with(&root));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(directory.path().metadata()?.permissions().mode() & 0o077, 0);
    }
    let read = |contents: &str| {
        let (other, mut file) = private_report(&root)?;
        assert_ne!(directory.path(), other.path());
        file.write_all(contents.as_bytes())?;
        collect(file, &selection, || false)
    };
    let event = r#"VSR:{"name":"test","status":"passed","source":{"path":"test.py","line":1}}"#;
    let lcov = "SF:test.py\nDA:1,1\nend_of_record\n";
    let good = format!("{event}\nVSR-LCOV\n{lcov}\nVSR-END\n");
    let measured = read(&good)?;
    assert_eq!(measured.tests[&selection.ids[0]].status, Status::Passed);
    assert!(measured.coverage.unwrap().is_ok());
    for malformed in [
        format!("{event}\n{good}"),
        good.replace("\"line\":1", "\"line\":2"),
        good.replace("\"test\"", "\"another\""),
        good.replace("\"test.py\"", "\"../test.py\""),
        event.to_owned(),
    ] {
        assert!(read(&malformed).is_err());
    }
    for broken in [
        good.replace("SF:test.py", "SF:../test.py"),
        good.replace("DA:1,1", "DA:0,1"),
        good.replace("VSR-END", ""),
    ] {
        let measured = read(&broken)?;
        assert!(measured.coverage.unwrap().is_err());
        assert_eq!(measured.tests[&selection.ids[0]].status, Status::Passed);
    }
    Ok(())
}

#[tokio::test]
async fn missing_package_does_not_import_project_and_timeout_stops_python() -> io::Result<()> {
    let Some(python) = std::env::var_os("VSRUSTIUM_TEST_COVERAGE_PYTHON") else { return Ok(()) };
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    let probe = "from pathlib import Path\nPath('executed').touch()\n";
    std::fs::write(root.join("test.py"), probe)?;
    std::fs::write(root.join("coverage.py"), probe)?;
    let (_directory, file) = private_report(&root)?;
    let (_cancel, mut rx) = oneshot::channel();
    let mut cmd = Command::new(&python);
    // -S simulates an interpreter without site packages, even in the opt-in environment.
    cmd.args(["-I", "-S", "-B", "-c", PYTHON, "unittest", "coverage"]);
    let output = execute_process(
        cmd,
        &root,
        &mut rx,
        Capture::Report(&file, Duration::from_secs(10)),
        Some(br#"{"test":["test.py",1]}"#),
    )
    .await?;
    assert!(
        !output.success && output.stderr.contains("Install coverage.py"),
        "{:?}",
        output.stderr
    );
    assert!(!root.join("executed").exists());
    assert_eq!(file.metadata()?.len(), 0);
    let mut slow = Command::new(python);
    slow.args(["-I", "-B", "-c", "import time; time.sleep(60)"]);
    let stopped = execute_process(
        slow,
        &root,
        &mut rx,
        Capture::Report(&file, Duration::from_millis(200)),
        None,
    )
    .await;
    assert!(stopped.is_err_and(|e| e.kind() == io::ErrorKind::TimedOut));
    Ok(())
}
