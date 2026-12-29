//! One bounded FIFO per PTY. Admission, accounting and closure share a
//! short critical section. No PTY I/O runs with that lock held.
use std::io::{self, Write};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::{lock_unpoisoned, TerminalError};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_EVENTS: usize = 256;

struct Open {
    sender: SyncSender<Vec<u8>>,
    // Both limits include the event currently being written.
    bytes: usize,
    events: usize,
}

pub(super) struct Queue(Mutex<Option<Open>>);

impl Queue {
    pub(super) fn spawn<W: Write + Send + 'static>(
        writer: Arc<Mutex<W>>,
    ) -> Result<(Arc<Self>, JoinHandle<()>), TerminalError> {
        let (sender, pending) = sync_channel(MAX_EVENTS);
        let input = Arc::new(Self(Mutex::new(Some(Open { sender, bytes: 0, events: 0 }))));
        // A failed child spawn must also release a worker waiting in recv().
        let queue = Arc::downgrade(&input);
        let worker = std::thread::Builder::new()
            .name("vsr-pty-writer".into())
            .spawn(move || {
                while let Ok(bytes) = pending.recv() {
                    let Some(input) = queue.upgrade() else { break };
                    let mut writer = lock_unpoisoned(&writer);
                    // Dropping the sender alone would drain queued commands
                    // after Kill. Check after any wait for the ConPTY writer.
                    if lock_unpoisoned(&input.0).is_none() {
                        break;
                    }
                    if let Err(error) = writer.write_all(&bytes).and_then(|_| writer.flush()) {
                        input.close();
                        tracing::warn!(%error, "Terminal input closed");
                        break;
                    }
                    let mut state = lock_unpoisoned(&input.0);
                    let Some(open) = state.as_mut() else { break };
                    open.bytes -= bytes.len();
                    open.events -= 1;
                }
            })
            .map_err(|err| TerminalError::PtyIo(err.to_string()))?;
        Ok((input, worker))
    }

    pub(super) fn send(&self, bytes: &[u8]) -> Result<(), TerminalError> {
        let full = || {
            TerminalError::Write(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Terminal input queue full (4 MiB or 256 events)",
            ))
        };
        let mut state = lock_unpoisoned(&self.0);
        let open = state.as_mut().ok_or(TerminalError::Closed)?;
        if bytes.len() > MAX_BYTES - open.bytes || open.events >= MAX_EVENTS {
            return Err(full());
        }
        open.sender.try_send(bytes.to_vec()).map_err(|error| match error {
            TrySendError::Full(_) => full(),
            TrySendError::Disconnected(_) => TerminalError::Closed,
        })?;
        open.bytes += bytes.len();
        open.events += 1;
        Ok(())
    }

    pub(super) fn close(&self) {
        lock_unpoisoned(&self.0).take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::time::Duration;

    struct PausedWriter {
        started: Sender<usize>,
        release: Receiver<io::Result<()>>,
    }

    impl Write for PausedWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.started.send(bytes.len()).expect("report write");
            self.release.recv_timeout(Duration::from_secs(5)).expect("resume write")?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn terminal_input_close_discards_waiting_events_without_waiting_for_a_write() {
        let (started, calls) = channel();
        let (resume, release) = channel();
        let (input, worker) =
            Queue::spawn(Arc::new(Mutex::new(PausedWriter { started, release }))).expect("worker");
        input.send(b"a").expect("first event");
        assert_eq!(calls.recv_timeout(Duration::from_secs(5)).expect("started"), 1);
        for _ in 1..MAX_EVENTS {
            input.send(b"b").expect("queued event");
        }
        assert!(
            matches!(input.send(b"c"), Err(TerminalError::Write(e)) if e.kind() == io::ErrorKind::WouldBlock)
        );
        input.close();
        assert!(matches!(input.send(b"d"), Err(TerminalError::Closed)));
        resume.send(Ok(())).expect("resume");
        worker.join().expect("writer exited");
        assert!(calls.try_recv().is_err());
    }

    #[test]
    fn terminal_input_write_failure_closes_a_full_queue() {
        let (started, calls) = channel();
        let (resume, release) = channel();
        let (input, worker) =
            Queue::spawn(Arc::new(Mutex::new(PausedWriter { started, release }))).expect("worker");
        input.send(&vec![0; MAX_BYTES]).expect("full buffer");
        assert_eq!(calls.recv_timeout(Duration::from_secs(5)).expect("started"), MAX_BYTES);
        assert!(
            matches!(input.send(b"x"), Err(TerminalError::Write(e)) if e.kind() == io::ErrorKind::WouldBlock)
        );
        resume.send(Err(io::ErrorKind::BrokenPipe.into())).expect("resume");
        worker.join().expect("writer exited");
        assert!(matches!(input.send(b"x"), Err(TerminalError::Closed)));
    }
}
