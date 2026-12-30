use super::*;
use serde_json::json;

#[cfg(windows)]
mod windows;

fn matcher() -> Value {
    json!({
        "owner":"service", "pattern":{"regexp":"(?!)"},
        "background":{"beginsPattern":"^Starting$", "endsPattern":"^Готово 123$"}
    })
}

#[test]
fn background_requires_an_explicit_unambiguous_monitor() {
    for (field, value) in [
        ("background", json!(null)),
        ("owner", json!(42)),
        ("pattern", json!([])),
        ("pattern", json!({"regexp":"(.+)"})),
        ("base", json!("$tsc")),
        ("watching", json!({})),
    ] {
        let mut m = matcher();
        m[field] = value;
        assert!(Matcher::parse(&m).is_err(), "{m}");
    }
    for (field, value) in [
        ("beginsPattern", json!("Starting")),
        ("beginsPattern", json!("^$")),
        ("beginsPattern", json!({"regexp":"^Starting$","file":1})),
        ("endsPattern", json!("^Starting$")),
        ("endsPattern", json!("^Ready.*$")),
        ("endsPattern", json!("^Ready\n$")),
        ("endsPattern", json!("^Ready\u{202e}$")),
        ("endsPattern", json!(format!("^{}$", "a".repeat(129)))),
        ("activeOnStart", json!("true")),
        ("active", json!(true)),
    ] {
        let mut m = matcher();
        m["background"][field] = value;
        assert!(Matcher::parse(&m).is_err(), "{m}");
    }
}

#[test]
fn background_only_accepts_complete_exact_lines_after_start_and_rejects_restarts() {
    let m = Matcher::parse(&matcher()).unwrap();
    let mut lines = Lines::new(m.clone());
    for byte in "Готово 123\nStarting\r\nprefix Готово 123\nГотово 123 \nГотово 123\r".as_bytes()
    {
        lines.push(&[*byte]).unwrap();
        assert!(!lines.ready);
    }
    lines.push(b"\n").unwrap();
    assert!(lines.ready);
    assert!(lines.push(b"Starting\n").is_err());
    let mut active = matcher();
    active["background"]["activeOnStart"] = json!(true);
    let mut eager = Lines::new(Matcher::parse(&active).unwrap());
    eager.push("Готово 123\n".as_bytes()).unwrap();
    assert!(eager.ready);
    assert!(Lines::new(m.clone()).push(&vec![b'a'; MAX_LINE + 1]).is_err());
    let mut bounded = Lines::new(m);
    bounded.remaining = 3;
    assert!(bounded.push(b"abcd").is_err());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn background_timeout_stops_the_process_without_ui_polling_or_a_partial_line() {
    use crate::tasks::Task;
    use rustix::process::{waitid, Pid, WaitId, WaitIdOptions};
    use std::time::Instant;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut m = matcher();
    m["background"]["activeOnStart"] = json!(true);
    let task = Task::resolve(
        &json!({
            "label":"test", "type":"process","command":"/bin/sh",
            "args":["-c", "echo $$ > leader; echo 'Готово 123' >&2; printf 'Готово 123'; exec sleep 30"],
            "isBackground":true,"problemMatcher":m
        }),
        root,
        None,
        &[],
        None,
    )
    .unwrap();
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let watcher = Watch::with_timeout(
        &runtime,
        &task,
        task.background.as_ref().unwrap(),
        Duration::from_secs(2),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !watcher.reader.is_finished() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(watcher.ready().unwrap_err().contains("timed out"));
    let pid = Pid::from_raw(
        std::fs::read_to_string(root.join("leader")).unwrap().trim().parse().unwrap(),
    )
    .unwrap();
    loop {
        let status = waitid(
            WaitId::Pid(pid),
            WaitIdOptions::NOHANG | WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        );
        if matches!(status, Err(rustix::io::Errno::CHILD)) {
            break;
        }
        assert!(Instant::now() < deadline, "timed out process was not reaped");
        std::thread::sleep(Duration::from_millis(10));
    }
}
