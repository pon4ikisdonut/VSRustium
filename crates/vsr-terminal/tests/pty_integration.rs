#![cfg(unix)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use vsr_terminal::{
    TerminalColor, TerminalError, TerminalManager, TerminalSession, TerminalSpawnOptions,
};

fn wait_for_text(session: &TerminalSession, needle: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let text = session.plain_text();
        if text.contains(needle) || Instant::now() >= deadline {
            return text;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn spawns_command_and_captures_output() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);

    let opts = TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", "echo hello-vsr"])
        .with_size(24, 80)
        .with_on_output(Arc::new(move || {
            hits_clone.fetch_add(1, Ordering::Relaxed);
        }));

    let session = TerminalSession::spawn(opts).expect("spawn sh");
    let text = wait_for_text(&session, "hello-vsr", Duration::from_secs(5));
    assert!(text.contains("hello-vsr"), "expected hello-vsr in snapshot:\n{text}");
    assert!(hits.load(Ordering::Relaxed) >= 1, "expected output callback to fire");

    let status = session.shutdown().expect("shutdown");
    assert!(status.is_some());
    assert!(!session.is_alive());
}

#[test]
fn parses_ansi_colors_and_styles() {
    let opts = TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", "printf '\\033[1;31;48;2;10;20;30mCOLOR\\033[0m\\n'"])
        .with_size(10, 40);

    let session = TerminalSession::spawn(opts).expect("spawn ansi test");
    let text = wait_for_text(&session, "COLOR", Duration::from_secs(5));
    assert!(text.contains("COLOR"), "output:\n{text}");

    let snap = session.snapshot();
    let cell = snap.cell(0, 0).expect("cell (0,0)");
    assert_eq!(cell.ch, 'C');
    assert!(cell.bold);
    assert_eq!(cell.fg, TerminalColor::Indexed(1));
    assert_eq!(cell.bg, TerminalColor::Rgb(10, 20, 30));

    let _ = session.shutdown();
}

#[test]
fn resize_updates_dimensions() {
    let opts = TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", "sleep 2"])
        .with_size(24, 80);

    let session = TerminalSession::spawn(opts).expect("spawn sleep");
    assert_eq!(session.size(), (24, 80));

    session.resize(40, 120).expect("resize");
    assert_eq!(session.size(), (40, 120));

    let snap = session.snapshot();
    assert_eq!(snap.rows, 40);
    assert_eq!(snap.cols, 120);

    // Must cleanly terminate and reap even while `sleep 2` is running.
    let _ = session.shutdown().expect("shutdown");
    assert!(!session.is_alive());
}

#[test]
fn interactive_write_and_clean_exit() {
    let opts = TerminalSpawnOptions::default().with_shell("/bin/sh").with_size(24, 80);

    let session = TerminalSession::spawn(opts).expect("spawn interactive sh");
    session.write_str("echo interactive-ok\n").expect("write echo");

    let text = wait_for_text(&session, "interactive-ok", Duration::from_secs(5));
    assert!(text.contains("interactive-ok"), "output:\n{text}");

    session.write_str("exit 0\n").expect("write exit");
    let deadline = Instant::now() + Duration::from_secs(5);
    while session.is_alive() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    let status = session.shutdown().expect("shutdown");
    assert_eq!(status.map(|s| s.exit_code), Some(0));
}

#[test]
fn terminal_input_shutdown_never_submits_a_partial_command() {
    let dir = tempfile::tempdir().unwrap();
    let opts = TerminalSpawnOptions::default()
        .with_cwd(dir.path())
        .with_shell("/bin/sh")
        .with_args(["-c", "echo ready; read -r line || exit 19; printf %s \"$line\" > submitted"]);
    let session = TerminalSession::spawn(opts).unwrap();
    assert!(wait_for_text(&session, "ready", Duration::from_secs(5)).contains("ready"));
    // Wait for the PTY to echo the text, without sending a line ending.
    session.write_str("incomplete").unwrap();
    assert!(wait_for_text(&session, "incomplete", Duration::from_secs(5)).contains("incomplete"));
    session.shutdown().unwrap();
    assert!(!dir.path().join("submitted").exists(), "Kill sent Enter on the user's behalf");
}

#[test]
fn terminal_input_shutdown_does_not_confirm_an_empty_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let opts = TerminalSpawnOptions::default()
        .with_cwd(dir.path())
        .with_shell("/bin/sh")
        .with_args(["-c", "echo ready; read -r line && touch accepted"]);
    let session = TerminalSession::spawn(opts).unwrap();
    assert!(wait_for_text(&session, "ready", Duration::from_secs(5)).contains("ready"));
    drop(session);
    assert!(!dir.path().join("accepted").exists(), "closing an idle prompt sent a newline");
}

#[test]
fn closing_a_terminal_with_a_background_job_returns_promptly() {
    let opts = TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", "trap '' HUP; sleep 3 & echo ready; wait"]);
    let session = TerminalSession::spawn(opts).expect("spawn shell");
    let text = wait_for_text(&session, "ready", Duration::from_secs(5));
    assert!(text.contains("ready"));
    let start = Instant::now();
    assert!(session.shutdown().unwrap().is_some());
    assert!(start.elapsed() < Duration::from_secs(2), "shutdown took {:?}", start.elapsed());
    assert!(!session.is_alive());
}

#[test]
fn manager_multi_tab_lifecycle() {
    let mut mgr = TerminalManager::new();
    assert!(mgr.is_empty());

    let opts1 = TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", "echo tab-one; sleep 1"]);
    let opts2 = TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", "echo tab-two; sleep 1"]);

    let id1 = mgr.create(opts1, Some("One".to_string())).expect("create tab 1");
    let id2 = mgr.create(opts2, None).expect("create tab 2");
    assert_eq!(mgr.len(), 2);
    assert_eq!(mgr.active_id(), Some(id2));

    assert!(mgr.rename(id2, "Two"));
    assert_eq!(mgr.get(id2).map(|t| t.title.as_str()), Some("Two"));

    assert!(mgr.switch(id1));
    assert_eq!(mgr.active_id(), Some(id1));

    assert!(mgr.close(id1));
    assert_eq!(mgr.len(), 1);
    assert_eq!(mgr.active_id(), Some(id2));

    mgr.close_all();
    assert!(mgr.is_empty());
    assert_eq!(mgr.active_id(), None);
}

#[test]
fn tracks_bracketed_paste_application_cursor_and_bell() {
    let opts = TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", "printf '\\033[?2004h\\033[?1h\\007DONE\\n'"])
        .with_size(10, 40);

    let session = TerminalSession::spawn(opts).expect("spawn modes test");
    let text = wait_for_text(&session, "DONE", Duration::from_secs(5));
    assert!(text.contains("DONE"), "output:\n{text}");

    let snap = session.snapshot();
    assert!(snap.bracketed_paste());
    assert!(snap.application_cursor());
    assert!(snap.bell_count() >= 1);
    assert!(session.bracketed_paste());
    assert!(session.application_cursor());
    assert!(session.bell_count() >= 1);

    let _ = session.shutdown();
}

#[test]
fn terminal_input_rejects_the_first_write_after_natural_exit() {
    let opts = TerminalSpawnOptions::default().with_shell("/bin/sh").with_args(["-c", "exit 0"]);
    let session = TerminalSession::spawn(opts).expect("spawn shell");
    let deadline = Instant::now() + Duration::from_secs(5);
    while session.exit_status().is_none() {
        assert!(Instant::now() < deadline, "shell did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(session.write_bytes(b"a"), Err(TerminalError::Closed)));
}

#[test]
fn child_not_reading_does_not_block_input_resize_snapshot_or_close() {
    let opts = TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", "stty raw -echo && echo READY && exec sleep 8"]);
    let session = TerminalSession::spawn(opts).unwrap();
    assert!(wait_for_text(&session, "READY", Duration::from_secs(3)).contains("READY"));
    let start = Instant::now();
    session.write_bytes(&vec![b'x'; 1024 * 1024]).unwrap();
    assert!(session.write_bytes(&vec![0; 4 * 1024 * 1024 + 1]).is_err());
    session.resize(20, 40).unwrap();
    assert_eq!(session.snapshot().cols, 40);
    session.shutdown().unwrap();
    assert!(session.write_bytes(b"a").is_err());
    assert!(start.elapsed() < Duration::from_secs(5));
}
