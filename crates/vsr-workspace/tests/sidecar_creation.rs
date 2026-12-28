#![cfg(unix)]

use std::path::Path;
use std::process::Command;
use std::sync::Barrier;
use vsr_workspace::{coordination_lock_path, FileLockGuard, WorkspaceError};

#[test]
fn first_open_has_one_lock_owner_even_with_competing_creators() {
    // A private child HOME gives us genuinely new names on every run without
    // changing environment variables in a multithreaded test process.
    const CHILD: &str = "VSR_TEST_PRIVATE_LOCK_HOME";
    let Some(home) = std::env::var_os(CHILD) else {
        let home = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "first_open_has_one_lock_owner_even_with_competing_creators"])
            .env(CHILD, home.path())
            .env("HOME", home.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    };
    let home = Path::new(&home);
    for round in 0..32 {
        let path = coordination_lock_path(&home.join(format!("shared-{round}.txt")));
        assert!(path.starts_with(home));
        assert!(!path.exists());
        let start = Barrier::new(4);
        let results = std::thread::scope(|scope| {
            let jobs = std::array::from_fn::<_, 4, _>(|_| {
                scope.spawn(|| {
                    start.wait();
                    FileLockGuard::try_lock_exclusive(&path)
                })
            });
            jobs.map(|job| job.join().unwrap())
        });
        // Keep all four results (including the winning guard) alive until
        // every other writer has attempted to acquire the lock.
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1, "{results:?}");
        for result in results.iter().filter_map(|r| r.as_ref().err()) {
            assert!(matches!(result, WorkspaceError::FileLocked(p) if p == &path), "{result}");
        }
        drop(results);
        let _guard = FileLockGuard::try_lock_exclusive(&path).unwrap();
    }
}
