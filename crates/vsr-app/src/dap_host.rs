//! Non-blocking async DAP host bridging `vsr_lsp::DapSession` to the UI thread.
//!
//! Owns the active debug adapter session, runs a dedicated event pump as the
//! sole `next_event` caller, and forwards events/results/errors back through a
//! dedicated mpsc channel tagged with a session generation ID so stale
//! sessions are discarded by the consumer.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use vsr_lsp::{
    DapBreakpoint, DapBreakpointSpec, DapEvaluateResult, DapEvent, DapLaunchConfig, DapScope,
    DapSession, DapStackFrame, DapState, DapThread, DapVariable, DebugAdapterSpec, LspError,
};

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
    generation: u64,
    tx: mpsc::UnboundedSender<DapHostMessage>,
    repaint_cb: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl DapHost {
    /// Creates an empty DAP host bound to the application Tokio runtime.
    pub fn new(runtime: Arc<Runtime>, tx: mpsc::UnboundedSender<DapHostMessage>) -> Self {
        Self { runtime, session: None, generation: 0, tx, repaint_cb: None }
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
    ///
    /// Spawns the adapter subprocess synchronously, stores the session, then
    /// starts the event pump **before** `initialize`/`launch` so early events
    /// are not missed. All subsequent messages carry the new generation ID;
    /// any prior session is shut down first.
    pub fn start_session(&mut self, spec: &DebugAdapterSpec, config: DapLaunchConfig) {
        // Shut down any existing session first (increments generation).
        self.shutdown_session();

        self.generation += 1;
        let generation = self.generation;

        // Spawn the adapter synchronously so we can store the session.
        let adapter_args: Vec<&str> = spec.args.to_vec();
        let session = match DapSession::spawn(spec.command, &adapter_args) {
            Ok(s) => Arc::new(s),
            Err(err) => {
                let _ = self.tx.send(DapHostMessage::Error {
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
        let runtime = Arc::clone(&self.runtime);

        // Start the event pump BEFORE initialize/launch so early events
        // (e.g. `initialized`, `output`) are captured. The pump is the sole
        // caller of `next_event`.
        let pump_session = Arc::clone(&session);
        let pump_tx = tx.clone();
        let pump_repaint = repaint.clone();
        runtime.spawn(async move {
            while let Some(event) = pump_session.next_event().await {
                let is_term = matches!(event.event.as_str(), "terminated" | "exited");
                let _ = pump_tx.send(DapHostMessage::Event { generation, event });
                if is_term {
                    let _ = pump_tx.send(DapHostMessage::Terminated { generation });
                    break;
                }
                if let Some(cb) = &pump_repaint {
                    cb();
                }
            }
        });

        // Now initialize and launch asynchronously.
        runtime.spawn(async move {
            if let Err(err) = session.initialize().await {
                let _ = tx.send(DapHostMessage::Error {
                    generation,
                    message: format!("initialize failed: {err}"),
                });
                let _ = session.shutdown().await;
                if let Some(cb) = &repaint {
                    cb();
                }
                return;
            }
            let _ = tx.send(DapHostMessage::StateChanged { generation, state: DapState::Ready });

            if let Err(err) = session.launch(&config).await {
                let _ = tx.send(DapHostMessage::Error {
                    generation,
                    message: format!("launch failed: {err}"),
                });
                let _ = session.shutdown().await;
                if let Some(cb) = &repaint {
                    cb();
                }
                return;
            }
            let _ = tx.send(DapHostMessage::StateChanged { generation, state: DapState::Running });
            if let Some(cb) = &repaint {
                cb();
            }
        });
    }

    /// Shuts down the current session, if any, and clears it.
    ///
    /// Increments the generation so any in-flight messages from the old
    /// session are treated as stale by the consumer.
    pub fn shutdown_session(&mut self) {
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
        let Some(session) = self.session.clone() else {
            let _ = self.tx.send(DapHostMessage::Error {
                generation: self.generation,
                message: "no active DAP session".to_string(),
            });
            return;
        };
        let generation = self.generation;
        let path = source_path.to_path_buf();
        let lines = lines.to_vec();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let specs: Vec<DapBreakpointSpec> =
                lines.iter().map(|l| DapBreakpointSpec::new(*l)).collect();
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
        let path = source_path.to_path_buf();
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
