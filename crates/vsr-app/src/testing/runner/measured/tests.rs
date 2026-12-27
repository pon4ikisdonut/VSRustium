use super::*;
use crate::testing::{Status, TestId};
use std::io::Write;
use tokio::process::Command;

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
