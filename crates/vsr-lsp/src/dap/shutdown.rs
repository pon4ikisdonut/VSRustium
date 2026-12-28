//! Stop owns the original child handle until it has been reaped. Never look
//! up an adapter by name: a new debug session may already have started.
use super::{DapSession, DapState, DapWriterCmd, LspError};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use tokio::time::timeout;

const EXIT_WAIT: Duration = Duration::from_secs(2);

impl DapSession {
    /// Before local initialization no target has been launched, and a stuck
    /// adapter cannot service disconnect. Otherwise ask it to end the debuggee
    /// first. Always let a container transport forward the disconnect.
    pub async fn shutdown(&self) -> Result<(), LspError> {
        let mut slot = self.child.lock().await;
        let Some(child) = slot.as_mut() else { return Ok(()) };
        let local = !self.is_mapped();
        let cold = local && self.state().await == DapState::Initializing;
        if !cold {
            if local {
                let _ = timeout(EXIT_WAIT, self.disconnect()).await;
            } else {
                let _ = self.disconnect().await;
            }
            if let Some(tx) = self.writer_tx.lock().await.take() {
                let (ack_tx, ack_rx) = oneshot::channel();
                let _ = timeout(Duration::from_secs(1), async {
                    if tx.send(DapWriterCmd::CloseStdin(ack_tx)).await.is_ok() {
                        let _ = ack_rx.await;
                    }
                })
                .await;
            }
        }
        let reaped = if cold || !matches!(timeout(EXIT_WAIT, child.wait()).await, Ok(Ok(_))) {
            if local {
                stop_tree(child).await;
            }
            let _ = child.start_kill();
            timeout(EXIT_WAIT, child.wait())
                .await
                .map_err(|_| LspError::Timeout(2000))
                .and_then(|result| result.map_err(LspError::Io))
                .map(|_| ())
        } else {
            Ok(())
        };
        if reaped.is_ok() {
            *slot = None;
        }
        // A helper process may have inherited the output pipe. Do not rely
        // on receiving EOF to wake callers or drop a cancelled initialize.
        self.writer_tx.lock().await.take();
        self.state.lock().await.transition(DapState::Terminated);
        self.events.close().await;
        for task in std::mem::take(&mut *self.tasks.lock().await) {
            task.abort();
            let _ = task.await;
        }
        self.pending.lock().await.clear();
        reaped
    }
}

async fn stop_tree(child: &mut Child) {
    // The local adapter owns its Unix process group. Until wait() reaps
    // the leader its PID cannot be reused by an unrelated group.
    #[cfg(windows)]
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    let Some(pid) = child.id() else { return };
    #[cfg(unix)]
    let mut command = {
        let mut cmd = Command::new("/bin/kill");
        cmd.args(["-KILL", "--", &format!("-{pid}")]);
        cmd
    };
    #[cfg(windows)]
    let mut command = {
        let Some(root) = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .filter(|root| root.is_absolute())
        else {
            return;
        };
        let mut cmd = Command::new(root.join(r"System32\taskkill.exe"));
        cmd.creation_flags(0x0800_0000).args(["/T", "/F", "/PID", &pid.to_string()]);
        cmd
    };
    #[cfg(any(unix, windows))]
    let _ = timeout(
        Duration::from_secs(1),
        command
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
    )
    .await;
}
