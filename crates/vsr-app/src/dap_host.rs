//! Non-blocking async DAP host bridging `vsr_lsp::DapSession` to the UI thread.
//!
//! Owns the active debug adapter session, runs a dedicated event pump as the
//! sole `next_event` caller, and forwards events/results/errors back through a
//! dedicated mpsc channel tagged with a session generation ID so stale
//! sessions are discarded by the consumer.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::runtime::Runtime;
use tokio::sync::{mpsc, oneshot};
use vsr_lsp::{
    DapBreakpoint, DapBreakpointSpec, DapEvaluateResult, DapEvent, DapLaunchConfig, DapScope,
    DapSession, DapStackFrame, DapState, DapThread, DapVariable, DebugAdapterSpec, LspError,
};

/// A reviewed debugpy executable and an application-owned test harness.
pub(crate) struct PythonCode {
    pub adapter: String,
    pub code: &'static str,
}

/// Messages sent from background Tokio tasks back to the UI thread.
///
/// Every variant carries a `generation` ID so the consumer can discard
/// messages from stale (replaced or shut-down) sessions.
#[derive(Debug)]
pub enum DapHostMessage {
    /// Session lifecycle state changed.
    StateChanged { generation: u64, state: DapState },
    /// A debug adapter event was received (e.g. `stopped`, `continued`).
    Event { generation: u64, event: DapEvent },
    /// Result of `setBreakpoints`.
    BreakpointsSet { generation: u64, source_path: PathBuf, breakpoints: Vec<DapBreakpoint> },
    /// Result of `threads`.
    ThreadsReady { generation: u64, threads: Vec<DapThread> },
    /// Result of `stackTrace`.
    StackTraceReady { generation: u64, thread_id: i64, frames: Vec<DapStackFrame> },
    /// Result of `scopes`.
    ScopesReady { generation: u64, frame_id: i64, scopes: Vec<DapScope> },
    /// Result of `variables`.
    VariablesReady { generation: u64, variables_reference: i64, variables: Vec<DapVariable> },
    /// Result of `evaluate` (Debug Console REPL).
    EvaluateReady { generation: u64, expression: String, result: DapEvaluateResult },
    /// Result of a control request (`continue`, `stepOver`, `stepIn`, `stepOut`, `pause`).
    ControlResult { generation: u64, command: String, result: Result<(), String> },
    /// An error occurred during session setup or a request.
    Error { generation: u64, message: String },
    /// Startup failed and the adapter must be released.
    LaunchFailed { generation: u64, message: String },
    /// The session terminated (adapter exited or was shut down).
    Terminated { generation: u64 },
}

/// App-owned DAP host managing a single active debug adapter session.
///
/// Wired into `VsrAppState` via the `dap_tx`/`dap_rx` mpsc channel. All
/// background-to-UI messages carry a `generation` ID so stale sessions are
/// discarded by the consumer in `drain_dap_messages`.
pub struct DapHost {
    runtime: Arc<Runtime>,
    session: Option<Arc<DapSession>>,
    session_task: Option<tokio::task::JoinHandle<()>>,
    generation: u64,
    tx: mpsc::UnboundedSender<DapHostMessage>,
    repaint_cb: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl DapHost {
    /// Creates an empty DAP host bound to the application Tokio runtime.
    pub fn new(runtime: Arc<Runtime>, tx: mpsc::UnboundedSender<DapHostMessage>) -> Self {
        Self { runtime, session: None, session_task: None, generation: 0, tx, repaint_cb: None }
    }

    /// Updates the repaint callback invoked when DAP messages arrive.
    pub fn set_repaint_callback(&mut self, cb: Arc<dyn Fn() + Send + Sync>) {
        self.repaint_cb = Some(cb);
    }

    /// Returns the current session generation ID.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns whether an active session exists.
    #[must_use]
    pub fn has_session(&self) -> bool {
        self.session.is_some()
    }

    /// Returns the active session, if any.
    #[must_use]
    pub fn session(&self) -> Option<Arc<DapSession>> {
        self.session.clone()
    }

    /// Starts a new debug session with the given adapter spec and launch config.
    pub fn start_session(&mut self, spec: &DebugAdapterSpec, config: DapLaunchConfig) {
        self.start_session_with_breakpoints(spec, config, BTreeMap::new());
    }

    /// The event pump must run during launch. Some adapters defer their launch
    /// response until the client sends configurationDone.
    pub fn start_session_with_breakpoints(
        &mut self,
        spec: &DebugAdapterSpec,
        config: DapLaunchConfig,
        breakpoints: BTreeMap<PathBuf, Vec<usize>>,
    ) {
        self.start_configured(spec, config, breakpoints, None);
    }

    pub(crate) fn start_configured(
        &mut self,
        spec: &DebugAdapterSpec,
        config: DapLaunchConfig,
        breakpoints: BTreeMap<PathBuf, Vec<usize>>,
        python: Option<PythonCode>,
    ) {
        self.shutdown_session();
        let generation = self.generation;
        if !spec.uses_stdio() {
            let _ = self.tx.send(DapHostMessage::LaunchFailed {
                generation,
                message: format!("{} requires a TCP connection", spec.display_name),
            });
            if let Some(cb) = &self.repaint_cb {
                cb();
            }
            return;
        }
        let _guard = self.runtime.enter();
        let command = python.as_ref().map_or(spec.command, |p| p.adapter.as_str());
        let session = match DapSession::spawn(command, spec.args) {
            Ok(session) => Arc::new(session),
            Err(err) => {
                let _ = self.tx.send(DapHostMessage::LaunchFailed {
                    generation,
                    message: format!("failed to spawn adapter '{}': {err}", spec.command),
                });
                if let Some(cb) = &self.repaint_cb {
                    cb();
                }
                return;
            }
        };
        self.session = Some(Arc::clone(&session));
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.session_task = Some(self.runtime.spawn(async move {
            let (initialized_tx, initialized_rx) = oneshot::channel();
            let mut initialized_tx = Some(initialized_tx);
            let startup = configure_session(
                &session,
                config,
                python.map(|p| p.code),
                breakpoints,
                initialized_rx,
                &tx,
                generation,
            );
            tokio::pin!(startup);
            let mut starting = true;
            loop {
                tokio::select! {
                    result = &mut startup, if starting => {
                        starting = false;
                        if let Err(message) = result {
                            let _ = tx.send(DapHostMessage::LaunchFailed { generation, message });
                            break;
                        }
                        let state = session.state().await;
                        let _ = tx.send(DapHostMessage::StateChanged { generation, state });
                    }
                    event = session.next_event() => {
                        let Some(event) = event else {
                            let message = if starting {
                                DapHostMessage::LaunchFailed {
                                    generation,
                                    message: "Adapter disconnected during launch".to_owned(),
                                }
                            } else {
                                DapHostMessage::Terminated { generation }
                            };
                            let _ = tx.send(message);
                            break;
                        };
                        if event.event == "initialized" {
                            if let Some(sender) = initialized_tx.take() {
                                let _ = sender.send(());
                            }
                        }
                        let terminated = matches!(event.event.as_str(), "terminated" | "exited");
                        let _ = tx.send(DapHostMessage::Event { generation, event });
                        if terminated {
                            let _ = tx.send(DapHostMessage::Terminated { generation });
                            break;
                        }
                    }
                }
                if let Some(cb) = &repaint {
                    cb();
                }
            }
            if let Some(cb) = &repaint {
                cb();
            }
        }));
    }

    /// Shuts down the current session, if any, and clears it.
    ///
    /// Increments the generation so any in-flight messages from the old
    /// session are treated as stale by the consumer.
    pub fn shutdown_session(&mut self) {
        if let Some(task) = self.session_task.take() {
            task.abort();
        }
        if let Some(session) = self.session.take() {
            let old_gen = self.generation;
            self.generation += 1;
            let tx = self.tx.clone();
            self.runtime.spawn(async move {
                let _ = session.shutdown().await;
                let _ = tx.send(DapHostMessage::Terminated { generation: old_gen });
            });
        } else {
            self.generation += 1;
        }
    }

    /// Sets breakpoints for a source file (plain line breakpoints).
    pub fn set_breakpoints(&self, source_path: &Path, lines: &[usize]) {
        let specs: Vec<_> = lines.iter().copied().map(DapBreakpointSpec::new).collect();
        self.set_breakpoints_spec(source_path, &specs);
    }

    /// Sets breakpoints with full specs (conditions, hit conditions, logpoints).
    pub fn set_breakpoints_spec(&self, source_path: &Path, specs: &[DapBreakpointSpec]) {
        let Some(session) = self.session.clone() else {
            let _ = self.tx.send(DapHostMessage::Error {
                generation: self.generation,
                message: "no active DAP session".to_string(),
            });
            return;
        };
        let generation = self.generation;
        let path = match adapter_path(&session, source_path) {
            Ok(path) => path,
            Err(message) => {
                let _ = self.tx.send(DapHostMessage::Error { generation, message });
                return;
            }
        };
        let specs = specs.to_vec();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            match session.set_breakpoints_spec(&path, &specs).await {
                Ok(bps) => {
                    let _ = tx.send(DapHostMessage::BreakpointsSet {
                        generation,
                        source_path: path,
                        breakpoints: bps,
                    });
                }
                Err(err) => {
                    let _ = tx.send(DapHostMessage::Error {
                        generation,
                        message: format!("setBreakpoints failed: {err}"),
                    });
                }
            }
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Requests the current thread list.
    pub fn request_threads(&self) {
        let Some(session) = self.session.clone() else {
            let _ = self.tx.send(DapHostMessage::Error {
                generation: self.generation,
                message: "no active DAP session".to_string(),
            });
            return;
        };
        let generation = self.generation;
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            match session.threads().await {
                Ok(threads) => {
                    let _ = tx.send(DapHostMessage::ThreadsReady { generation, threads });
                }
                Err(err) => {
                    let _ = tx.send(DapHostMessage::Error {
                        generation,
                        message: format!("threads failed: {err}"),
                    });
                }
            }
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Requests stack frames for `thread_id`.
    pub fn request_stack_trace(&self, thread_id: i64) {
        let Some(session) = self.session.clone() else {
            let _ = self.tx.send(DapHostMessage::Error {
                generation: self.generation,
                message: "no active DAP session".to_string(),
            });
            return;
        };
        let generation = self.generation;
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            match session.stack_trace(thread_id).await {
                Ok(frames) => {
                    let _ =
                        tx.send(DapHostMessage::StackTraceReady { generation, thread_id, frames });
                }
                Err(_) if session.state().await != DapState::Stopped => {}
                Err(err) => {
                    let _ = tx.send(DapHostMessage::Error {
                        generation,
                        message: format!("stackTrace failed: {err}"),
                    });
                }
            }
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Requests variable scopes for a stack frame.
    pub fn request_scopes(&self, frame_id: i64) {
        let Some(session) = self.session.clone() else {
            let _ = self.tx.send(DapHostMessage::Error {
                generation: self.generation,
                message: "no active DAP session".to_string(),
            });
            return;
        };
        let generation = self.generation;
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            match session.scopes(frame_id).await {
                Ok(scopes) => {
                    let _ = tx.send(DapHostMessage::ScopesReady { generation, frame_id, scopes });
                }
                Err(_) if session.state().await != DapState::Stopped => {}
                Err(err) => {
                    let _ = tx.send(DapHostMessage::Error {
                        generation,
                        message: format!("scopes failed: {err}"),
                    });
                }
            }
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Requests variables under a `variablesReference` handle.
    pub fn request_variables(&self, variables_reference: i64) {
        let Some(session) = self.session.clone() else {
            let _ = self.tx.send(DapHostMessage::Error {
                generation: self.generation,
                message: "no active DAP session".to_string(),
            });
            return;
        };
        let generation = self.generation;
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            match session.variables(variables_reference).await {
                Ok(vars) => {
                    let _ = tx.send(DapHostMessage::VariablesReady {
                        generation,
                        variables_reference,
                        variables: vars,
                    });
                }
                Err(_) if session.state().await != DapState::Stopped => {}
                Err(err) => {
                    let _ = tx.send(DapHostMessage::Error {
                        generation,
                        message: format!("variables failed: {err}"),
                    });
                }
            }
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Evaluates an expression in the debuggee (Debug Console REPL).
    pub fn evaluate(&self, expression: &str, frame_id: Option<i64>, context: Option<&str>) {
        let Some(session) = self.session.clone() else {
            let _ = self.tx.send(DapHostMessage::Error {
                generation: self.generation,
                message: "no active DAP session".to_string(),
            });
            return;
        };
        let generation = self.generation;
        let expr = expression.to_string();
        let ctx = context.map(ToString::to_string);
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            match session.evaluate(&expr, frame_id, ctx.as_deref()).await {
                Ok(result) => {
                    let _ = tx.send(DapHostMessage::EvaluateReady {
                        generation,
                        expression: expr,
                        result,
                    });
                }
                Err(err) => {
                    let _ = tx.send(DapHostMessage::Error {
                        generation,
                        message: format!("evaluate failed: {err}"),
                    });
                }
            }
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Continues execution for `thread_id`.
    pub fn continue_exec(&self, thread_id: i64) {
        self.control_request("continue", thread_id, |s, tid| {
            Box::pin(async move { s.continue_exec(tid).await })
        });
    }

    /// Steps over (`next`) for `thread_id`.
    pub fn step_over(&self, thread_id: i64) {
        self.control_request("next", thread_id, |s, tid| {
            Box::pin(async move { s.step_over(tid).await })
        });
    }

    /// Steps into (`stepIn`) for `thread_id`.
    pub fn step_in(&self, thread_id: i64) {
        self.control_request("stepIn", thread_id, |s, tid| {
            Box::pin(async move { s.step_in(tid).await })
        });
    }

    /// Steps out (`stepOut`) for `thread_id`.
    pub fn step_out(&self, thread_id: i64) {
        self.control_request("stepOut", thread_id, |s, tid| {
            Box::pin(async move { s.step_out(tid).await })
        });
    }

    /// Pauses execution of `thread_id`.
    pub fn pause(&self, thread_id: i64) {
        self.control_request("pause", thread_id, |s, tid| {
            Box::pin(async move { s.pause(tid).await })
        });
    }

    /// Internal helper for control requests (continue/step/pause).
    fn control_request<F>(&self, command: &str, thread_id: i64, f: F)
    where
        F: FnOnce(
                Arc<DapSession>,
                i64,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<serde_json::Value, LspError>> + Send>,
            > + Send
            + 'static,
    {
        let Some(session) = self.session.clone() else {
            let _ = self.tx.send(DapHostMessage::Error {
                generation: self.generation,
                message: "no active DAP session".to_string(),
            });
            return;
        };
        let generation = self.generation;
        let cmd = command.to_string();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let result = f(session, thread_id).await;
            let _ = tx.send(DapHostMessage::ControlResult {
                generation,
                command: cmd,
                result: result.map(|_| ()).map_err(|e| e.to_string()),
            });
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Cleanly shuts down the active session and releases all resources.
    pub fn shutdown(&mut self) {
        self.shutdown_session();
    }
}

// debugpy verifies verbatim Windows paths but misses stops when Python opens
// the same file by its ordinary drive or UNC path. Use one spelling throughout.
fn adapter_path(session: &DapSession, path: &Path) -> Result<PathBuf, String> {
    if session.is_debugpy() {
        Ok(PathBuf::from(crate::tasks::variables::command_path(path)?.as_ref()))
    } else {
        Ok(path.to_path_buf())
    }
}

async fn configure_session(
    session: &DapSession,
    mut config: DapLaunchConfig,
    code: Option<&'static str>,
    breakpoints: BTreeMap<PathBuf, Vec<usize>>,
    initialized: oneshot::Receiver<()>,
    tx: &mpsc::UnboundedSender<DapHostMessage>,
    generation: u64,
) -> Result<(), String> {
    if session.is_debugpy() {
        config.program = adapter_path(session, &config.program)?;
        config.cwd = config.cwd.as_deref().map(|p| adapter_path(session, p)).transpose()?;
    }
    let capabilities =
        session.initialize().await.map_err(|err| format!("initialize failed: {err}"))?;
    let supports_done = capabilities["supportsConfigurationDoneRequest"].as_bool() == Some(true);
    let launch = async {
        match code {
            Some(code) => session.launch_python_code(&config, code).await,
            None => session.launch(&config).await,
        }
        .map_err(|err| format!("launch failed: {err}"))
    };
    let configure = async {
        if !supports_done && breakpoints.is_empty() {
            return Ok(());
        }
        tokio::time::timeout(std::time::Duration::from_secs(10), initialized)
            .await
            .map_err(|_| "Timed out waiting for the adapter's initialized event".to_owned())?
            .map_err(|_| "Adapter disconnected during initialization".to_owned())?;
        for (source_path, lines) in breakpoints {
            let source_path = adapter_path(session, &source_path)?;
            let breakpoints = session
                .set_breakpoints(&source_path, &lines)
                .await
                .map_err(|err| format!("setBreakpoints failed: {err}"))?;
            let _ =
                tx.send(DapHostMessage::BreakpointsSet { generation, source_path, breakpoints });
        }
        if supports_done {
            session
                .configuration_done()
                .await
                .map_err(|err| format!("configurationDone failed: {err}"))?;
        }
        Ok(())
    };
    tokio::try_join!(launch, configure)?;
    Ok(())
}

impl Drop for DapHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_runtime() -> Arc<Runtime> {
        Arc::new(
            tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime"),
        )
    }

    #[test]
    fn launch_waits_for_configuration_done_and_preserves_early_stop() {
        const ADAPTER: &str = r#"
import json, sys
def read(command):
    length = int(sys.stdin.buffer.readline().split(b':')[1])
    assert not sys.stdin.buffer.readline().strip()
    request = json.loads(sys.stdin.buffer.read(length))
    assert request['command'] == command
    return request
def send(**msg):
    data = json.dumps(msg).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n' % len(data) + data)
    sys.stdout.buffer.flush()
def respond(req, body={}):
    send(type='response', success=True, request_seq=req['seq'], body=body)
respond(read('initialize'), {'supportsConfigurationDoneRequest': True})
launch = read('launch')
assert launch['arguments']['args'] == ['a b']
assert launch['arguments']['env'] == {'K': 'V'}
assert launch['arguments']['stopOnEntry']
send(type='event', event='initialized')
bp = read('setBreakpoints')
assert bp['arguments']['breakpoints'] == [{'line': 7}]
respond(bp, {'breakpoints':[{'line': 7, 'verified': True}]})
respond(read('configurationDone'))
send(type='event', event='stopped', body={'threadId': 9})
respond(launch)
respond(read('disconnect'))
"#;
        let spec = DebugAdapterSpec {
            id: "mock",
            display_name: "Mock",
            // Windows installations expose python.exe directly. Avoid the
            // python3 Store alias and keep the mock independent of site packages.
            command: if cfg!(windows) { "python" } else { "python3" },
            args: &["-I", "-S", "-u", "-c", ADAPTER],
            languages: &[],
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let runtime = make_runtime();
        let mut host = DapHost::new(runtime.clone(), tx);
        host.start_session_with_breakpoints(
            &spec,
            DapLaunchConfig {
                name: "Run".into(),
                program: "app".into(),
                cwd: None,
                args: vec!["a b".into()],
                env: vec![("K".into(), "V".into())],
                stop_on_entry: true,
            },
            BTreeMap::from([(PathBuf::from("src.rs"), vec![7])]),
        );
        runtime.block_on(async {
            let mut stopped = false;
            let mut configured = false;
            let mut launched = false;
            // Allow the 10s DAP request timeout to report the actual failing command.
            tokio::time::timeout(std::time::Duration::from_secs(15), async {
                while let Some(message) = rx.recv().await {
                    match message {
                        DapHostMessage::BreakpointsSet { breakpoints, .. } => {
                            configured = breakpoints[0].verified;
                        }
                        DapHostMessage::Event { event, .. } if event.event == "stopped" => {
                            stopped = event.body["threadId"] == 9;
                        }
                        DapHostMessage::StateChanged { state, .. } => {
                            assert_eq!(state, DapState::Stopped);
                            launched = true;
                        }
                        DapHostMessage::LaunchFailed { message, .. } => panic!("{message}"),
                        DapHostMessage::Terminated { .. } => panic!("adapter exited before launch"),
                        _ => {}
                    }
                    if stopped && launched {
                        break;
                    }
                }
                assert!(configured && stopped && launched);
            })
            .await
            .unwrap_or_else(|_| panic!(
                "mock DAP launch timeout: configured={configured}, stopped={stopped}, launched={launched}"
            ));
            let session = host.session().expect("session");
            tokio::time::timeout(std::time::Duration::from_secs(16), session.shutdown())
                .await
                .expect("mock DAP shutdown timeout")
                .expect("shutdown");
        });
    }

    #[test]
    fn host_starts_with_no_session_and_zero_generation() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let host = DapHost::new(make_runtime(), tx);
        assert!(!host.has_session());
        assert_eq!(host.generation(), 0);
        assert!(host.session().is_none());
    }

    #[test]
    fn shutdown_session_increments_generation() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut host = DapHost::new(make_runtime(), tx);
        assert_eq!(host.generation(), 0);
        host.shutdown_session();
        assert_eq!(host.generation(), 1);
        host.shutdown_session();
        assert_eq!(host.generation(), 2);
    }

    #[test]
    fn dap_host_message_is_debug() {
        let msg = DapHostMessage::StateChanged { generation: 1, state: DapState::Ready };
        let s = format!("{msg:?}");
        assert!(s.contains("StateChanged"));
        assert!(s.contains("Ready"));
    }

    #[test]
    fn generation_ids_distinguish_stale_messages() {
        // Simulate two sessions: gen 1 and gen 2. Messages from gen 1 should
        // be identifiable as stale when the host is at gen 2.
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _ = tx.send(DapHostMessage::Event {
            generation: 1,
            event: DapEvent { event: "stopped".to_string(), body: serde_json::json!({}) },
        });
        let _ = tx.send(DapHostMessage::Event {
            generation: 2,
            event: DapEvent { event: "stopped".to_string(), body: serde_json::json!({}) },
        });

        let msg1 = rx.try_recv().expect("first message");
        let msg2 = rx.try_recv().expect("second message");
        match (msg1, msg2) {
            (
                DapHostMessage::Event { generation: g1, .. },
                DapHostMessage::Event { generation: g2, .. },
            ) => {
                assert_eq!(g1, 1);
                assert_eq!(g2, 2);
                assert_ne!(g1, g2, "generations must differ to detect staleness");
            }
            _ => panic!("expected Event messages"),
        }
    }

    #[test]
    fn request_helpers_send_error_when_no_session() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let host = DapHost::new(make_runtime(), tx);
        assert!(!host.has_session());

        host.request_threads();
        let msg = rx.try_recv().expect("error message");
        match msg {
            DapHostMessage::Error { generation, message } => {
                assert_eq!(generation, 0);
                assert!(message.contains("no active DAP session"));
            }
            _ => panic!("expected Error message"),
        }

        host.evaluate("1+1", None, None);
        let msg = rx.try_recv().expect("error message");
        match msg {
            DapHostMessage::Error { message, .. } => {
                assert!(message.contains("no active DAP session"));
            }
            _ => panic!("expected Error message"),
        }

        host.continue_exec(1);
        let msg = rx.try_recv().expect("error message");
        match msg {
            DapHostMessage::Error { message, .. } => {
                assert!(message.contains("no active DAP session"));
            }
            _ => panic!("expected Error message"),
        }
    }
}
