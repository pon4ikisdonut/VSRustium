//! Use this test binary for both processes, with no system shell, interpreter
//! or Task Manager needed. The descendant holds a file and inherits stdout.
use super::*;
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::time::Instant;

const TEST: &str = "tasks::background::tests::windows::background_windows_job_owns_descendants";
const ROLE: &str = "VSRUSTIUM_TEST_BG_JOB_ROLE";
const ARGS: [&str; 4] = ["--exact", TEST, "--nocapture", "--test-threads=1"];

fn until(condition: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(12);
    while !condition() {
        assert!(Instant::now() < end, "timed out waiting for background fixture");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn background_windows_job_owns_descendants() {
    let exe = std::env::current_exe().unwrap();
    match std::env::var(ROLE).as_deref() {
        Ok("member") => {
            let _held = File::options()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .open("member.lock")
                .unwrap();
            println!("\nReady");
            // Fail-safe for broken cancellation in a test build.
            std::thread::sleep(Duration::from_secs(35));
            return;
        }
        Ok("leader") => {
            println!("\nStarting");
            let mut member = std::process::Command::new(exe)
                .args(ARGS)
                .env(ROLE, "member")
                .creation_flags(0x0800_0000)
                .spawn()
                .unwrap();
            until(|| Path::new("exit-leader").exists());
            // The test deliberately leaves the live member in the job.
            assert!(member.try_wait().unwrap().is_none());
            return;
        }
        _ => {}
    }
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    for exit_first in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut m = matcher();
        m["background"]["endsPattern"] = json!("^Ready$");
        let task = Task::resolve(
            &json!({
                "label":"test", "type":"process","command":exe,"args":ARGS,
                "options":{"env":{(ROLE):"leader"}},
                "isBackground":true,"problemMatcher":m
            }),
            root,
            None,
            &[],
            None,
        )
        .unwrap();
        let watch = Watch::start(&runtime, &task, task.background.as_ref().unwrap()).unwrap();
        until(|| watch.ready().unwrap());
        let lock = root.join("member.lock");
        assert_eq!(File::open(&lock).unwrap_err().raw_os_error(), Some(32));
        if exit_first {
            File::create(root.join("exit-leader")).unwrap();
            // The reader must notice the leader exiting even though the
            // descendant still holds the pipe. Do not poll the GUI here.
            until(|| watch.reader.is_finished());
            assert!(watch.ready().is_err());
        }
        drop(watch);
        until(|| File::open(&lock).is_ok());
    }
}
