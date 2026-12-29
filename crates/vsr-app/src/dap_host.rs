//! Non-blocking async DAP host bridging `vsr_lsp::DapSession` to the UI thread.
//!
//! Owns the active debug adapter session, runs a dedicated event pump as the
//! sole `next_event` caller, and forwards events/results/errors back through a
//! dedicated mpsc channel tagged with a session generation ID so stale
//! sessions are discarded by the consumer.

mod breakpoints;
#[cfg(test)]
mod startup_tests;
use breakpoints::{Request, Requests};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use tokio::runtime::Runtime;
use tokio::sync::{mpsc, oneshot};
use vsr_lsp::{
    DapBreakpoint, DapBreakpointSpec, DapEvaluateResult, DapEvent, DapLaunchConfig, DapScope,
    DapSession, DapStackFrame, DapState, DapThread, DapVariable, DebugAdapterSpec,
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
    /// Progress from startup or an explicit Stop. Never changes the session.
    Status {
        generation: u64,
        message: &'static str,
    },
    /// Session lifecycle state changed.
    StateChanged {
        generation: u64,
        state: DapState,
    },
    /// A debug adapter event was received (e.g. `stopped`, `continued`).
    Event {
        generation: u64,
        revision: u64,
        event: DapEvent,
    },
    /// Result of `setBreakpoints`.
    BreakpointsSet {
        generation: u64,
        revision: u64,
        source_path: PathBuf,
        requested: Vec<DapBreakpointSpec>,
        breakpoints: Vec<DapBreakpoint>,
    },
    BreakpointsFailed {
        generation: u64,
        revision: u64,
        source_path: PathBuf,
        message: String,
    },
    /// Result of `threads`.
    ThreadsReady {
        generation: u64,
        revision: u64,
        threads: Vec<DapThread>,
    },
    /// Result of `stackTrace`.
    StackTraceReady {
        generation: u64,
        revision: u64,
        thread_id: i64,
        frames: Vec<DapStackFrame>,
    },
    /// Result of `scopes`.
    ScopesReady {
        generation: u64,
        revision: u64,
        frame_id: i64,
        scopes: Vec<DapScope>,
    },
    /// Result of `variables`.
    VariablesReady {
        generation: u64,
        revision: u64,
        variables_reference: i64,
        variables: Vec<DapVariable>,
    },
    /// Result of `evaluate` (Debug Console REPL).
    EvaluateReady {
        generation: u64,
        expression: String,
        result: DapEvaluateResult,
    },
    /// One watch row owns the ticket, even for errors. Never echo it to the REPL.
    WatchReady {
        generation: u64,
        revision: u64,
        ticket: Weak<()>,
        result: Result<DapEvaluateResult, String>,
    },
    /// Result of a control request (`continue`, `stepOver`, `stepIn`, `stepOut`, `pause`).
    ControlResult {
        generation: u64,
        revision: u64,
        command: String,
        result: Result<(), String>,
    },
    /// An error occurred during session setup or a request.
    Error {
        generation: u64,
        message: String,
    },
    /// Startup failed and the adapter must be released.
    LaunchFailed {
        generation: u64,
        message: String,
    },
    /// The session terminated (adapter exited or was shut down).
    Terminated {
        generation: u64,
    },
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
    closing_sessions: Vec<tokio::task::JoinHandle<()>>,
    requests: Option<mpsc::UnboundedSender<Request>>,
    generation: u64,
    // Adapters can reuse thread and frame IDs at consecutive stops. The event
    // pump invalidates prior work even while the UI has yet to drain its queue.
    revision: Arc<AtomicU64>,
    watch_gate: Arc<tokio::sync::Mutex<()>>,
    tx: mpsc::UnboundedSender<DapHostMessage>,
    repaint_cb: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl DapHost {
    /// Creates an empty DAP host bound to the application Tokio runtime.
    pub fn new(runtime: Arc<Runtime>, tx: mpsc::UnboundedSender<DapHostMessage>) -> Self {
        Self {
            runtime,
            session: None,
            session_task: None,
            closing_sessions: Vec::new(),
            requests: None,
            generation: 0,
            revision: Arc::default(),
            watch_gate: Arc::default(),
            tx,
            repaint_cb: None,
        }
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

    pub(crate) fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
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
        let specs = breakpoints
            .into_iter()
            .map(|(path, lines)| (path, lines.into_iter().map(DapBreakpointSpec::new).collect()))
            .collect();
        self.start_configured(spec, config, specs, None);
    }

    pub(crate) fn start_configured(
        &mut self,
        spec: &DebugAdapterSpec,
        config: DapLaunchConfig,
        breakpoints: BTreeMap<PathBuf, Vec<DapBreakpointSpec>>,
        python: Option<PythonCode>,
    ) {
        let executable = match &python {
            Some(review) => Some(PathBuf::from(&review.adapter)).filter(|p| p.is_absolute()),
            None => vsr_lsp::find_in_path(spec.command),
        };
        self.start_local(spec, config, breakpoints, executable, python.map(|p| p.code));
    }

    // A pre-launch task may change the filesystem between review and launch.
    // Keep the reviewed absolute adapter path through the final spawn.
    pub(crate) fn start_local(
        &mut self,
        spec: &DebugAdapterSpec,
        config: DapLaunchConfig,
        breakpoints: BTreeMap<PathBuf, Vec<DapBreakpointSpec>>,
        executable: Option<PathBuf>,
        code: Option<&'static str>,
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
        let session = match executable
            .filter(|path| path.is_absolute())
            .ok_or_else(|| format!("Adapter '{}' not available on PATH", spec.command))
            .and_then(|path| DapSession::spawn(path, spec.args).map_err(|e| e.to_string()))
        {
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
        drop(_guard);
        self.run_session(session, config, breakpoints, code);
    }

    pub(crate) fn start_container(
        &mut self,
        command: tokio::process::Command,
        mount: vsr_lsp::client::workspace::WorkspaceMap,
        config: DapLaunchConfig,
        breakpoints: BTreeMap<PathBuf, Vec<DapBreakpointSpec>>,
    ) -> Result<(), String> {
        self.shutdown_session();
        let session = {
            let _guard = self.runtime.enter();
            DapSession::spawn_mapped_debugpy(command, mount)
                .map_err(|err| format!("Could not start Docker stdio: {err}"))?
        };
        self.run_session(Arc::new(session), config, breakpoints, None);
        Ok(())
    }

    fn run_session(
        &mut self,
        session: Arc<DapSession>,
        config: DapLaunchConfig,
        breakpoints: BTreeMap<PathBuf, Vec<DapBreakpointSpec>>,
        code: Option<&'static str>,
    ) {
        let generation = self.generation;
        self.session = Some(Arc::clone(&session));
        let (requests, mut queue) = Requests::new(breakpoints);
        self.requests = Some(requests);
        let lifecycle = self.revision.clone();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.session_task = Some(self.runtime.spawn(async move {
            let (initialized_tx, initialized_rx) = oneshot::channel();
            let mut initialized_tx = Some(initialized_tx);
            let starting = AtomicBool::new(true);
            let controller = async {
                let capabilities = configure_session(
                    &session,
                    config,
                    code,
                    &mut queue,
                    initialized_rx,
                    &tx,
                    generation,
                )
                .await?;
                starting.store(false, Ordering::Relaxed);
                let state = session.state().await;
                let _ = tx.send(DapHostMessage::StateChanged { generation, state });
                if let Some(cb) = &repaint {
                    cb();
                }
                while let Some(request) = queue.recv().await {
                    if matches!(&request, Request::Control(_, _, issued) if *issued != lifecycle.load(Ordering::Acquire)) {
                        // Never run a queued step or continue against a later stop.
                        continue;
                    }
                    let reply = request.execute(&session, generation, &capabilities).await;
                    let _ = tx.send(reply);
                    if let Some(cb) = &repaint {
                        cb();
                    }
                }
                Ok::<(), String>(())
            };
            tokio::pin!(controller);
            let notice = tokio::time::sleep(std::time::Duration::from_secs(3));
            tokio::pin!(notice);
            let mut notified = false;
            loop {
                tokio::select! {
                    _ = &mut notice, if !notified && starting.load(Ordering::Relaxed) => {
                        notified = true;
                        if session.state().await == DapState::Initializing {
                            let _ = tx.send(DapHostMessage::Status {
                                generation,
                                message: "Waiting for the debug adapter and program to start. Use Stop (Shift+F5) to cancel.",
                            });
                        }
                    }
                    result = &mut controller => {
                        if let Err(message) = result {
                            let _ = tx.send(DapHostMessage::LaunchFailed { generation, message });
                        }
                        break;
                    }
                    event = session.next_event() => {
                        let Some(event) = event else {
                            let message = if starting.load(Ordering::Relaxed) {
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
                        if terminated || matches!(event.event.as_str(), "stopped" | "continued") {
                            lifecycle.fetch_add(1, Ordering::AcqRel);
                        }
                        let revision = lifecycle.load(Ordering::Acquire);
                        let _ = tx.send(DapHostMessage::Event { generation, revision, event });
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
        self.close(false);
    }

    /// Unlike replacement and automatic shutdown, an explicit Stop owns a
    /// visible completion status. Only the next idle generation may show it.
    pub(crate) fn stop_session(&mut self) {
        self.close(true);
    }

    fn close(&mut self, user_stop: bool) {
        self.revision.fetch_add(1, Ordering::AcqRel);
        self.revision = Arc::default();
        self.watch_gate = Arc::default();
        self.requests = None;
        let controller = self.session_task.take();
        if let Some(task) = &controller {
            task.abort();
        }
        self.generation += 1;
        if let Some(session) = self.session.take() {
            let generation = self.generation;
            let tx = self.tx.clone();
            let repaint = self.repaint_cb.clone();
            let closing = self.runtime.spawn(async move {
                if let Some(task) = controller {
                    let _ = task.await;
                }
                let result = session.shutdown().await;
                if user_stop {
                    let message = match result {
                        Ok(()) => {
                            DapHostMessage::Status { generation, message: "Debug session stopped." }
                        }
                        Err(error) => DapHostMessage::Error {
                            generation,
                            message: format!("Stopping debug adapter failed: {error}"),
                        },
                    };
                    let _ = tx.send(message);
                    if let Some(cb) = repaint {
                        cb();
                    }
                }
            });
            self.closing_sessions.retain(|task| !task.is_finished());
            self.closing_sessions.push(closing);
        }
    }

    /// Sets breakpoints for a source file (plain line breakpoints).
    pub fn set_breakpoints(&self, source_path: &Path, lines: &[usize]) {
        let specs: Vec<_> = lines.iter().copied().map(DapBreakpointSpec::new).collect();
        self.set_breakpoints_spec(source_path, &specs);
    }

    /// Sets breakpoints with full specs (conditions, hit conditions, logpoints).
    pub fn set_breakpoints_spec(&self, source_path: &Path, specs: &[DapBreakpointSpec]) {
        self.enqueue(Request::Replace(source_path.to_owned(), specs.to_vec(), 0));
    }

    pub(crate) fn replace_breakpoints(
        &self,
        path: &Path,
        specs: Vec<DapBreakpointSpec>,
        revision: u64,
    ) -> bool {
        self.requests
            .as_ref()
            .is_some_and(|tx| tx.send(Request::Replace(path.to_owned(), specs, revision)).is_ok())
    }

    fn enqueue(&self, request: Request) {
        if !self.requests.as_ref().is_some_and(|tx| tx.send(request).is_ok()) {
            let _ = self.tx.send(DapHostMessage::Error {
                generation: self.generation,
                message: "no active DAP session".into(),
            });
        }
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
        let revision = self.revision();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            match session.threads().await {
                Ok(threads) => {
                    let _ = tx.send(DapHostMessage::ThreadsReady { generation, revision, threads });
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
        let revision = self.revision();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            match session.stack_trace(thread_id).await {
                Ok(frames) => {
                    let _ = tx.send(DapHostMessage::StackTraceReady {
                        generation,
                        revision,
                        thread_id,
                        frames,
                    });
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
        let revision = self.revision();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            match session.scopes(frame_id).await {
                Ok(scopes) => {
                    let _ = tx.send(DapHostMessage::ScopesReady {
                        generation,
                        revision,
                        frame_id,
                        scopes,
                    });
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
        let revision = self.revision();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            match session.variables(variables_reference).await {
                Ok(vars) => {
                    let _ = tx.send(DapHostMessage::VariablesReady {
                        generation,
                        revision,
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

    /// Serialize watch evaluations separately from execution controls. A slow
    /// watch must not leave a continue or step waiting in the same queue.
    pub(crate) fn evaluate_watch(
        &self,
        expression: String,
        frame_id: i64,
        revision: u64,
        ticket: Weak<()>,
    ) {
        let Some(session) = self.session.clone() else { return };
        let generation = self.generation;
        let lifecycle = self.revision.clone();
        let gate = self.watch_gate.clone();
        let tx = self.tx.clone();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let _guard = gate.lock().await;
            let current =
                || lifecycle.load(Ordering::Acquire) == revision && ticket.strong_count() != 0;
            if !current() {
                return;
            }
            let result = if session.state().await == DapState::Stopped && current() {
                session
                    .evaluate(&expression, Some(frame_id), Some("watch"))
                    .await
                    .map_err(|error| error.to_string())
            } else {
                Err("The debugger is no longer paused.".to_owned())
            };
            if current() {
                let _ =
                    tx.send(DapHostMessage::WatchReady { generation, revision, ticket, result });
                if let Some(cb) = &repaint {
                    cb();
                }
            }
        });
    }

    /// The UI must use the revision it displayed even if a new stop arrives
    /// between handling a click and putting the command on the queue.
    pub(crate) fn control_at(&self, command: &'static str, thread_id: i64, revision: u64) {
        self.enqueue(Request::Control(command, thread_id, revision));
    }

    /// Continues execution after all preceding breakpoint updates.
    pub fn continue_exec(&self, thread_id: i64) {
        self.control_at("continue", thread_id, self.revision());
    }

    pub fn step_over(&self, thread_id: i64) {
        self.control_at("next", thread_id, self.revision());
    }

    pub fn step_in(&self, thread_id: i64) {
        self.control_at("stepIn", thread_id, self.revision());
    }

    pub fn step_out(&self, thread_id: i64) {
        self.control_at("stepOut", thread_id, self.revision());
    }

    pub fn pause(&self, thread_id: i64) {
        self.control_at("pause", thread_id, self.revision());
    }

    /// Cleanly shuts down the active session and releases all resources.
    pub fn shutdown(&mut self) {
        self.shutdown_session();
        // Desktop exit only. Give a preceding Stop time to reap local helpers
        // or forward disconnect over Docker before the runtime is dropped.
        // Interactive stops and switches never block the UI.
        if self.closing_sessions.is_empty() || tokio::runtime::Handle::try_current().is_ok() {
            return;
        }
        let pending = std::mem::take(&mut self.closing_sessions);
        self.runtime.block_on(async move {
            let finish = async {
                for task in pending {
                    let _ = task.await;
                }
            };
            if tokio::time::timeout(std::time::Duration::from_secs(3), finish).await.is_err() {
                tracing::warn!("Timed out waiting for debugger shutdown");
            }
        });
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
    requests: &mut Requests,
    initialized: oneshot::Receiver<()>,
    tx: &mpsc::UnboundedSender<DapHostMessage>,
    generation: u64,
) -> Result<serde_json::Value, String> {
    if session.is_debugpy() {
        config.program = adapter_path(session, &config.program)?;
        config.cwd = config.cwd.as_deref().map(|p| adapter_path(session, p)).transpose()?;
    }
    let capabilities = session.initialize().await.map_err(|err| match err {
        vsr_lsp::LspError::Timeout(ms) => format!(
            "The debug adapter did not answer initialize within {} seconds. Check the adapter and try again.",
            ms / 1_000
        ),
        _ => format!("initialize failed: {err}"),
    })?;
    let supports_done = capabilities["supportsConfigurationDoneRequest"].as_bool() == Some(true);
    let launch = async {
        match code {
            Some(code) => session.launch_python_code(&config, code).await,
            None => session.launch(&config).await,
        }
        .map_err(|err| match err {
            vsr_lsp::LspError::Timeout(ms) => format!(
                "The debug adapter did not answer launch within {} seconds. Check whether the program started before trying again.",
                ms / 1_000
            ),
            _ => format!("launch failed: {err}"),
        })
    };
    let configure = async {
        if !supports_done && !requests.merge_pending() {
            return Ok(());
        }
        // The initialized event and launch response are awaited concurrently.
        // An adapter may start the program before sending either message.
        tokio::time::timeout(vsr_lsp::dap::LAUNCH_TIMEOUT, initialized)
            .await
            .map_err(|_| "Timed out waiting for the adapter's initialized event".to_owned())?
            .map_err(|_| "Adapter disconnected during initialization".to_owned())?;
        while let Some((path, (specs, revision))) = requests.next_source() {
            let result =
                breakpoints::install(session, generation, &capabilities, path, specs, revision)
                    .await?;
            let _ = tx.send(result);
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
    Ok(capabilities)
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
        configured_launch(false);
    }

    #[test]
    #[ignore = "real-time regression for a cold debuggee after adapter initialization"]
    fn cold_launch_outlasts_the_interactive_request_budget() {
        configured_launch(true);
    }

    fn configured_launch(cold: bool) {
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
if sys.argv[1:] == ['cold']:
    import time
    time.sleep(11)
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
            args: if cold {
                &["-I", "-S", "-u", "-c", ADAPTER, "cold"]
            } else {
                &["-I", "-S", "-u", "-c", ADAPTER]
            },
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
            // Let the protocol report a cold-start failure before this outer guard fires.
            let deadline = vsr_lsp::dap::INITIALIZE_TIMEOUT
                + vsr_lsp::dap::LAUNCH_TIMEOUT
                + std::time::Duration::from_secs(5);
            tokio::time::timeout(deadline, async {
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
            revision: 1,
            event: DapEvent { event: "stopped".to_string(), body: serde_json::json!({}) },
        });
        let _ = tx.send(DapHostMessage::Event {
            generation: 2,
            revision: 1,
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
