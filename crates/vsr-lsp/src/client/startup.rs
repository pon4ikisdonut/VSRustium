//! A cold executable can take longer to answer initialize than an interactive
//! request. Keep the extra budget local to this one exchange.
use super::{fail_all_pending, LspClient, LspError, Value, DEFAULT_KILL_WAIT, STATUS_FAILED};
use std::future::Future;
use std::sync::atomic::Ordering;
use std::time::Duration;

const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(30);

impl LspClient {
    /// Cancel an unpublished server when its owning session is retired.
    /// An unsuccessful handshake consumes the process and cannot be retried on it.
    pub async fn initialize_cancellable(
        &self,
        folders: &[(String, String)],
        cancelled: impl Future<Output = ()>,
    ) -> Result<Value, LspError> {
        self.startup(folders, cancelled, INITIALIZE_TIMEOUT).await
    }

    async fn startup(
        &self,
        folders: &[(String, String)],
        cancelled: impl Future<Output = ()>,
        timeout: Duration,
    ) -> Result<Value, LspError> {
        if matches!(self.status(), crate::LspStatus::Ready | crate::LspStatus::ShuttingDown) {
            return Err(LspError::Protocol("Language server has already initialized".into()));
        }
        let result = tokio::select! {
            biased;
            _ = cancelled => Err(LspError::Closed),
            result = self.handshake(folders, timeout) => result,
        };
        if result.is_err() {
            // Until initialize succeeds we cannot rely on a shutdown request.
            // Close the pipes, cancel any pending RPC and reap even if the
            // server ignores stdin EOF. Preserve the original startup error.
            self.writer_tx.lock().await.take();
            let tasks = std::mem::take(&mut *self.tasks.lock().await);
            for task in &tasks {
                task.abort();
            }
            if let Err(err) = self.reap_child(Duration::ZERO, DEFAULT_KILL_WAIT).await {
                tracing::warn!(server = %self.server_cmd, error = %err, "LSP startup cleanup failed");
            }
            for task in tasks {
                let _ = task.await;
            }
            fail_all_pending(&self.pending).await;
            self.status.store(STATUS_FAILED, Ordering::Release);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LspStatus, ShutdownOutcome};

    fn stalled_server() -> LspClient {
        let python = if cfg!(windows) { "python" } else { "python3" };
        LspClient::spawn(python, &["-I", "-S", "-c", "import time; time.sleep(60)"], "file:///test")
            .expect("start stalled language server")
    }

    async fn assert_retired(client: &LspClient) {
        assert_eq!(client.status(), LspStatus::Failed);
        assert!(client.child.lock().await.is_none());
        assert!(client.writer_tx.lock().await.is_none());
        assert!(client.pending.lock().await.is_empty());
        assert!(client.tasks.lock().await.is_empty());
        assert!(matches!(client.shutdown().await, Ok(ShutdownOutcome::AlreadyExited)));
    }

    #[tokio::test]
    async fn cold_start_timeout_reaps_the_child_without_changing_request_deadlines() {
        assert_eq!(INITIALIZE_TIMEOUT, Duration::from_secs(30));
        assert_eq!(super::super::DEFAULT_REQUEST_TIMEOUT, Duration::from_secs(10));
        let client = stalled_server();
        let error = client.startup(&[], std::future::pending(), Duration::from_millis(50)).await;
        assert!(matches!(error, Err(LspError::Timeout(50))));
        assert_retired(&client).await;
    }

    #[tokio::test]
    async fn cancellation_reaps_an_in_flight_initialize_and_drops_its_pending_request() {
        let client = stalled_server();
        let cancel = async {
            while client.pending.lock().await.is_empty() {
                tokio::task::yield_now().await;
            }
        };
        let error = client.initialize_cancellable(&[], cancel).await;
        assert!(matches!(error, Err(LspError::Closed)));
        assert_retired(&client).await;
    }

    #[tokio::test]
    #[ignore = "real cold startup takes over ten seconds"]
    async fn cold_initialize_outlasts_the_interactive_request_budget() {
        const SERVER: &str = r#"
import json, sys, time
def read():
    length = int(sys.stdin.buffer.readline().split(b':', 1)[1])
    assert not sys.stdin.buffer.readline().strip()
    return json.loads(sys.stdin.buffer.read(length))
def answer(msg, result):
    body = json.dumps(dict(jsonrpc='2.0', id=msg['id'], result=result)).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n' % len(body) + body)
    sys.stdout.buffer.flush()
msg = read()
assert msg['method'] == 'initialize'
time.sleep(11)
answer(msg, dict(capabilities=dict(textDocumentSync=1)))
assert read()['method'] == 'initialized'
msg = read()
assert msg['method'] == 'shutdown'
answer(msg, None)
assert read()['method'] == 'exit'
"#;
        let python = if cfg!(windows) { "python" } else { "python3" };
        let client = LspClient::spawn(python, &["-I", "-S", "-u", "-c", SERVER], "file:///test")
            .expect("start slow language server");
        client.initialize().await.expect("cold startup");
        assert_eq!(client.status(), LspStatus::Ready);
        assert!(matches!(
            client.shutdown().await,
            Ok(ShutdownOutcome::ExitedGracefully { exit_code: Some(0) })
        ));
    }
}
