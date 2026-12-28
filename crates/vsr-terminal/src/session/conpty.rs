//! Windows startup handshake for portable-pty's PSEUDOCONSOLE_INHERIT_CURSOR.
use super::lock_unpoisoned;
use std::io::Write;
use std::sync::{Arc, Mutex};

pub(super) type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

/// ConPTY waits for the initial position before starting the child. Every new
/// tab starts at row 1, column 1. Only answer the first bytes of the stream,
/// even if the request crosses reads. Never respond to later application data.
pub(super) fn initial_cursor<W: Write>(writer: &Arc<Mutex<W>>) -> impl FnMut(&[u8]) {
    // A blocked reader must not keep the input pipe open during shutdown.
    let writer = Arc::downgrade(writer);
    let mut remaining = b"\x1b[6n".as_slice();
    move |bytes| {
        if remaining.is_empty() {
            return;
        }
        let (expected, rest) = remaining.split_at(bytes.len().min(remaining.len()));
        if !bytes.starts_with(expected) {
            remaining = &[];
            return;
        }
        remaining = rest;
        if remaining.is_empty() {
            if let Some(input) = writer.upgrade() {
                let mut input = lock_unpoisoned(&input);
                if let Err(error) = input.write_all(b"\x1b[1;1R").and_then(|_| input.flush()) {
                    tracing::debug!(%error, "Failed to acknowledge ConPTY cursor request");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{TerminalSession, TerminalSpawnOptions};
    use super::{initial_cursor, lock_unpoisoned, Arc, Mutex};
    use std::time::{Duration, Instant};

    #[test]
    fn replies_to_the_initial_cursor_request_once_across_read_boundaries() {
        let request = b"\x1b[6n";
        for split in 0..=request.len() {
            let input = Arc::new(Mutex::new(Vec::new()));
            let mut handle = initial_cursor(&input);
            handle(&request[..split]);
            handle(&request[split..]);
            handle(b"hello\x1b[6n");
            handle(request);
            assert_eq!(*lock_unpoisoned(&input), b"\x1b[1;1R");
        }
        let input = Arc::new(Mutex::new(Vec::new()));
        let mut handle = initial_cursor(&input);
        handle(b"\x1b[6nfollowing text");
        assert_eq!(*lock_unpoisoned(&input), b"\x1b[1;1R");
    }

    #[test]
    fn ordinary_output_and_later_queries_generate_no_input() {
        for prefix in [b"welcome".as_slice(), b"\x1b[0m", b"\x1b[5n", b"\x1b[6X"] {
            let input = Arc::new(Mutex::new(Vec::new()));
            let mut handle = initial_cursor(&input);
            handle(prefix);
            handle(b"\x1b[6n");
            assert!(lock_unpoisoned(&input).is_empty());
            assert_eq!(Arc::strong_count(&input), 1);
        }
    }

    #[test]
    fn windows_conpty_starts_and_exits_without_user_input() {
        let options = TerminalSpawnOptions::default().with_shell("cmd.exe").with_args([
            "/d",
            "/q",
            "/c",
            "echo VSR_CONPTY_READY",
        ]);
        let session = TerminalSession::spawn(options).expect("spawn cmd.exe");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = session.exit_status() {
                assert!(status.success(), "cmd.exe failed: {status:?}");
                if session.plain_text().contains("VSR_CONPTY_READY") {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "ConPTY startup timed out: {}",
                session.plain_text()
            );
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}
