//! One ordered request stream and one continuous reader. Provider events may
//! arrive between replies; only the latest view registry is needed by the UI.
use super::{trees::Catalog, Reply};
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, BufWriter, Read, Write},
    process::{Child, Command, Stdio},
    sync::{
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex,
    },
};

type Repaint = Option<Arc<dyn Fn() + Send + Sync>>;
type Changes = Arc<Mutex<Option<Catalog>>>;

const LOADER: &str = include_str!("bootstrap.cjs");
const BRIDGE: &str = concat!(
    include_str!("controllers.cjs"),
    "\n",
    include_str!("test_run.cjs"),
    "\n",
    include_str!("trees.cjs"),
    "\n",
    include_str!("../extension_host.cjs")
);

#[derive(Debug)]
enum Outbound {
    Request(Value),
    CancelTest,
}

pub(super) struct Process {
    pub child: Child,
    input: SyncSender<Outbound>,
    pub output: Receiver<Result<Reply>>,
    changes: Changes,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn node_command() -> Result<Command> {
    let name = if cfg!(windows) { "node.exe" } else { "node" };
    let path = vsr_lsp::find_in_path(name)
        .filter(|path| path.file_name() == Some(std::ffi::OsStr::new(name)))
        .ok_or_else(|| anyhow::anyhow!("Node.js not found on an absolute PATH entry"))?;
    Ok(host_command(&path))
}

fn host_command(path: &std::path::Path) -> Command {
    let mut command = Command::new(path);
    command.env_remove("NODE_OPTIONS").env_remove("NODE_PATH");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

impl Process {
    #[cfg(test)]
    pub fn spawn() -> Result<Self> {
        Self::start(None)
    }

    pub fn start(repaint: Repaint) -> Result<Self> {
        let mut child = node_command()?
            .args(["-e", LOADER])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let writer = BufWriter::new(child.stdin.take().unwrap());
        let reader = BufReader::new(child.stdout.take().unwrap());
        // One request at a time, plus its optional cancellation record.
        let (input, requests) = mpsc::sync_channel(2);
        let (results, output) = mpsc::sync_channel(1);
        let changes = Changes::default();
        let updates = changes.clone();
        let disconnected = results.clone();
        std::thread::spawn(move || {
            if let Err(err) = write_requests(writer, requests) {
                let _ = disconnected.send(Err(err));
            }
        });
        std::thread::spawn(move || {
            if let Err(err) = read_replies(reader, &results, &updates, &repaint) {
                if results.send(Err(err)).is_ok() {
                    if let Some(wake) = repaint {
                        wake();
                    }
                }
            }
        });
        Ok(Self { child, input, output, changes })
    }

    pub(super) fn send(&self, request: Value) -> Result<()> {
        self.input
            .try_send(Outbound::Request(request))
            .map_err(|_| anyhow::anyhow!("Host unavailable"))
    }

    pub(super) fn cancel_test(&self) -> Result<()> {
        self.input.try_send(Outbound::CancelTest).map_err(|_| anyhow::anyhow!("Host unavailable"))
    }

    pub fn take_changes(&self) -> Option<Catalog> {
        self.changes.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

fn write_requests(mut writer: impl Write, requests: Receiver<Outbound>) -> Result<()> {
    // The only executable record is compiled into this binary. All later
    // records are ordinary JSON values, including paths and editor text.
    serde_json::to_writer(&mut writer, BRIDGE)?;
    writer.write_all(b"\n")?;
    let mut seq = 0_u64;
    let mut test = false;
    for message in requests {
        match message {
            Outbound::Request(request) => {
                seq += 1;
                test = request.get("test").is_some();
                serde_json::to_writer(&mut writer, &(seq, request))?;
            }
            Outbound::CancelTest => {
                // Out-of-band [0, test_sequence] never consumes a reply number.
                ensure!(test, "No test request to cancel");
                test = false;
                serde_json::to_writer(&mut writer, &(0, seq))?;
            }
        }
        writer.write_all(b"\n")?;
        writer.flush()?;
    }
    Ok(())
}

fn read_replies(
    mut reader: impl BufRead,
    results: &SyncSender<Result<Reply>>,
    changes: &Changes,
    repaint: &Repaint,
) -> Result<()> {
    let mut expected = 1;
    loop {
        let mut line = String::new();
        reader.by_ref().take(16 * 1024 * 1024).read_line(&mut line)?;
        ensure!(line.ends_with('\n'), "Host stopped or exceeded response limit");
        let mut reply: Reply = serde_json::from_str(&line)?;
        if let Some(catalog) = reply.notice.take() {
            ensure!(reply.seq == 0 && line.len() <= 64 * 1024, "Invalid view event");
            let replaced = changes.lock().unwrap_or_else(|e| e.into_inner()).replace(catalog);
            if replaced.is_some() {
                continue;
            }
        } else {
            ensure!(reply.seq == expected, "Unexpected extension host response");
            expected += 1;
            if results.send(Ok(reply)).is_err() {
                return Ok(());
            }
        }
        if let Some(wake) = repaint {
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_command_keeps_absolute_program_and_removes_node_overrides() {
        let program = std::env::current_exe().unwrap();
        let command = host_command(&program);
        assert_eq!(command.get_program(), program.as_os_str());
        for name in ["NODE_OPTIONS", "NODE_PATH"] {
            assert!(command.get_envs().any(|(key, value)| key == name && value.is_none()));
        }
    }

    #[test]
    fn coalesced_notices_cannot_consume_the_next_reply_or_reuse_a_sequence() -> Result<()> {
        let records = concat!(
            "{\"notice\":{\"version\":1,\"items\":[]}}\n",
            "{\"notice\":{\"version\":2,\"items\":[{\"id\":\"view\",\"title\":\"Tree\",\"serial\":2,\"revision\":2}]}}\n",
            "{\"seq\":1,\"messages\":[\"ready\"]}\n",
            "{\"seq\":1,\"edited\":\"late\"}\n"
        );
        let (sender, received) = mpsc::sync_channel(2);
        let changes = Changes::default();
        let error = read_replies(records.as_bytes(), &sender, &changes, &None).unwrap_err();
        assert!(error.to_string().contains("Unexpected"));
        assert_eq!(received.try_recv()??.messages, ["ready"]);
        assert!(received.try_recv().is_err());
        let mut views = crate::host::trees::Views::default();
        views.update(changes.lock().unwrap().take().unwrap())?;
        assert_eq!(views.count(), 1);
        Ok(())
    }

    #[test]
    fn cancellation_targets_only_the_last_test_without_renumbering_replies() -> Result<()> {
        use serde_json::json;
        let (tx, rx) = mpsc::channel();
        let test = json!({"test":{"action":"discover"}});
        let next = json!({"command":"fixture.next"});
        tx.send(Outbound::Request(test.clone()))?;
        tx.send(Outbound::CancelTest)?;
        tx.send(Outbound::Request(next.clone()))?;
        drop(tx);
        let mut bytes = Vec::new();
        write_requests(&mut bytes, rx)?;
        let records = std::str::from_utf8(&bytes)?
            .lines()
            .skip(1)
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(records, [json!([1, test]), json!([0, 1]), json!([2, next])]);
        for previous in [None, Some(next), Some(test)] {
            let (tx, rx) = mpsc::channel();
            if let Some(record) = previous {
                tx.send(Outbound::Request(record))?;
            }
            tx.send(Outbound::CancelTest)?;
            tx.send(Outbound::CancelTest)?;
            drop(tx);
            assert!(write_requests(std::io::sink(), rx).is_err());
        }
        Ok(())
    }

    #[test]
    fn windows_argv_contains_only_a_small_bootstrap_and_first_input_keeps_its_frame() -> Result<()>
    {
        let escaped = LOADER.encode_utf16().count() + LOADER.matches(['\n', '\\', '"']).count();
        assert!(escaped < 4096);
        assert!(BRIDGE.len() < 512 * 1024);
        let request =
            serde_json::json!({"command":"русский 🚀", "doc":{"text":"a\nb\r\n\u{2028}\u{2029}c"}});
        let (tx, rx) = mpsc::channel();
        tx.send(Outbound::Request(request.clone()))?;
        drop(tx);
        let mut bytes = Vec::new();
        write_requests(&mut bytes, rx)?;
        let mut lines = std::str::from_utf8(&bytes)?.lines();
        assert_eq!(serde_json::from_str::<String>(lines.next().unwrap())?, BRIDGE);
        assert_eq!(serde_json::from_str::<(u64, Value)>(lines.next().unwrap())?, (1, request));
        assert!(lines.next().is_none());
        Ok(())
    }
}
