use std::path::Path;
use std::process::Command;
use tempfile::TempDir;
use vsr_workspace::{FileLockGuard, WorkspaceError};

const PROBE_ENV: &str = "VSR_LOCK_PROBE_PATH";

#[derive(Debug, PartialEq, Eq)]
enum Probe {
    Acquired,
    Busy,
}

fn local_probe(path: &Path) -> Probe {
    match FileLockGuard::try_lock_exclusive(path) {
        Ok(guard) => {
            guard.unlock().expect("unlock probe");
            Probe::Acquired
        }
        Err(WorkspaceError::FileLocked(_)) => Probe::Busy,
        Err(other) => panic!("unexpected lock error: {other}"),
    }
}

fn child_probe(path: &Path) -> Probe {
    let status = Command::new(std::env::current_exe().expect("current_exe"))
        .args(["--exact", "probe_child_lock", "--nocapture"])
        .env(PROBE_ENV, path)
        .status()
        .expect("spawn child probe");
    match status.code() {
        Some(0) => Probe::Acquired,
        Some(2) => Probe::Busy,
        other => panic!("unexpected child probe exit code: {other:?}"),
    }
}

#[test]
fn probe_child_lock() {
    let Ok(path) = std::env::var(PROBE_ENV) else {
        // Normal test run without env var: nothing to probe.
        return;
    };
    if local_probe(Path::new(&path)) == Probe::Busy {
        std::process::exit(2);
    }
}

#[test]
fn file_lock_blocks_independent_handle_and_child_process_until_released() {
    let dir = TempDir::new().expect("tempdir");
    let lock_path = dir.path().join("fixture.lock");

    // 1. Before acquiring, child can acquire.
    assert_eq!(child_probe(&lock_path), Probe::Acquired);
    assert_eq!(local_probe(&lock_path), Probe::Acquired);

    // 2. Dropping a lock immediately inside a helper releases it before subsequent work.
    {
        let _tmp = FileLockGuard::lock_exclusive(&lock_path).expect("tmp lock");
    }
    assert_eq!(child_probe(&lock_path), Probe::Acquired);

    // 3. Keeping the guard alive blocks both an independent handle and a child process.
    let guard = FileLockGuard::lock_exclusive(&lock_path).expect("owner lock");
    assert_eq!(local_probe(&lock_path), Probe::Busy);
    assert_eq!(child_probe(&lock_path), Probe::Busy);

    // 4. Explicit unlock allows immediate acquisition.
    guard.unlock().expect("explicit unlock");
    assert_eq!(local_probe(&lock_path), Probe::Acquired);
    assert_eq!(child_probe(&lock_path), Probe::Acquired);

    // 5. Drop releases lock cleanly.
    let guard = FileLockGuard::lock_exclusive(&lock_path).expect("second owner lock");
    assert_eq!(child_probe(&lock_path), Probe::Busy);
    drop(guard);
    assert_eq!(child_probe(&lock_path), Probe::Acquired);
}
