use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, Mutex, Notify};
use tokio::task::JoinHandle;
use tracing::Instrument;

mod mounted;
mod shutdown;
use crate::client::workspace::WorkspaceMap;
use crate::codec::{LspFrameReader, LspFrameWriter};
use crate::error::LspError;
use crate::servers::find_in_path;

const DEFAULT_DAP_TIMEOUT: Duration = Duration::from_secs(10);

/// Time allowed for the first DAP request, including a cold adapter start.
pub const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(30);

/// A debuggee starts after the adapter has initialized. Starting an interpreter
/// inside a container can take longer than an interactive debugger request.
pub const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);

// Neither startup request can be safely retried. Stepping, inspecting,
// breakpoint edits and stopping keep the interactive deadline.
fn request_timeout(command: &str) -> Duration {
    match command {
        "initialize" => INITIALIZE_TIMEOUT,
        "launch" => LAUNCH_TIMEOUT,
        _ => DEFAULT_DAP_TIMEOUT,
    }
}

/// Built-in debug adapter launch specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DebugAdapterSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub command: &'static str,
    pub args: &'static [&'static str],
    pub languages: &'static [&'static str],
}

/// Discovery result for a debug adapter checked against `PATH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredDebugAdapter {
    pub spec: DebugAdapterSpec,
    pub executable: Option<PathBuf>,
}

impl DiscoveredDebugAdapter {
    #[must_use]
    pub fn is_available(&self) -> bool {
        self.executable.is_some()
    }
}

/// Built-in debug adapter catalog (`codelldb`, `lldb-dap`, `debugpy`, `dlv`).
pub const DEFAULT_DEBUG_ADAPTERS: &[DebugAdapterSpec] = &[
    DebugAdapterSpec {
        id: "codelldb",
        display_name: "CodeLLDB",
        command: "codelldb",
        args: &["--port", "0"],
        languages: &["rust", "c", "cpp"],
    },
    DebugAdapterSpec {
        id: "lldb-dap",
        display_name: "LLDB DAP",
        command: "lldb-dap",
        args: &[],
        languages: &["rust", "c", "cpp"],
    },
    DebugAdapterSpec {
        id: "debugpy",
        display_name: "debugpy",
        command: "debugpy-adapter",
        args: &[],
        languages: &["python"],
    },
    DebugAdapterSpec {
        id: "dlv",
        display_name: "Delve (Go)",
        command: "dlv",
        args: &["dap"],
        languages: &["go"],
    },
];

impl DebugAdapterSpec {
    /// The app's DAP transport uses the adapter's stdin/stdout pipes.
    #[must_use]
    pub fn uses_stdio(&self) -> bool {
        !matches!(self.id, "codelldb" | "dlv")
    }
}

/// Checks `PATH` for known debug adapters (`codelldb`, `lldb-dap`, `debugpy`, `dlv`).
#[must_use]
pub fn discover_debug_adapters() -> Vec<DiscoveredDebugAdapter> {
    DEFAULT_DEBUG_ADAPTERS
        .iter()
        .cloned()
        .map(|spec| {
            let executable = find_in_path(spec.command);
            DiscoveredDebugAdapter { spec, executable }
        })
        .collect()
}

/// Variable scope returned by DAP `scopes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DapScope {
    pub name: String,
    pub variables_reference: i64,
    pub expensive: bool,
}

/// Variable entry returned by DAP `variables`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DapVariable {
    pub name: String,
    pub value: String,
    pub kind: Option<String>,
    pub variables_reference: i64,
}

/// Result returned by DAP `evaluate` (used by the Debug Console REPL).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DapEvaluateResult {
    pub result: String,
    pub kind: Option<String>,
    pub variables_reference: i64,
}

/// Lifecycle state for a [`DapSession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DapState {
    Initializing,
    Ready,
    Running,
    Stopped,
    Terminated,
}

/// Even two consecutive stops at the same breakpoint are distinct events.
struct Lifecycle {
    state: DapState,
    revision: u64,
}

impl Lifecycle {
    fn new(state: DapState) -> Self {
        Self { state, revision: 0 }
    }

    fn transition(&mut self, state: DapState) {
        if self.state != DapState::Terminated {
            self.state = state;
            self.revision += 1;
        }
    }
}

/// Source breakpoint specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DapBreakpoint {
    pub id: Option<i64>,
    pub verified: bool,
    pub line: usize,
    pub source_path: Option<PathBuf>,
    pub message: Option<String>,
}

/// Source breakpoint requested by the client, with optional DAP conditions.
///
/// `condition` is a debuggee expression evaluated when the line is hit,
/// `hit_condition` is a hit-count expression (e.g. `>= 3`), and `log_message`
/// turns the breakpoint into a logpoint whose message is printed when hit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DapBreakpointSpec {
    pub line: usize,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
    pub log_message: Option<String>,
}

impl DapBreakpointSpec {
    /// Creates a plain breakpoint at `line` with no conditions.
    #[must_use]
    pub fn new(line: usize) -> Self {
        Self { line, condition: None, hit_condition: None, log_message: None }
    }

    /// Sets a debuggee expression condition evaluated on each hit.
    #[must_use]
    pub fn with_condition(mut self, condition: impl Into<String>) -> Self {
        self.condition = Some(condition.into());
        self
    }

    /// Sets a hit-count condition (e.g. `">= 3"`).
    #[must_use]
    pub fn with_hit_condition(mut self, hit_condition: impl Into<String>) -> Self {
        self.hit_condition = Some(hit_condition.into());
        self
    }

    /// Sets a logpoint message printed when the line is hit.
    #[must_use]
    pub fn with_log_message(mut self, log_message: impl Into<String>) -> Self {
        self.log_message = Some(log_message.into());
        self
    }
}

/// Debuggee thread descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DapThread {
    pub id: i64,
    pub name: String,
}

/// Call stack frame returned by DAP `stackTrace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DapStackFrame {
    pub id: i64,
    pub name: String,
    pub source_path: Option<PathBuf>,
    pub line: usize,
    pub column: usize,
}

/// Launch configuration for debugging a target program (e.g. via `codelldb`, `lldb-dap`, `debugpy`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DapLaunchConfig {
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub stop_on_entry: bool,
    pub env: Vec<(String, String)>,
}

/// Event emitted by a debug adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DapEvent {
    pub event: String,
    pub body: Value,
}

const EVENT_QUEUE_DEPTH: usize = 64;

#[derive(Default)]
struct EventQueue {
    state: Mutex<EventQueueState>,
    changed: Notify,
}

#[derive(Default)]
struct EventQueueState {
    events: VecDeque<DapEvent>,
    closed: bool,
}

impl EventQueue {
    async fn push(&self, event: DapEvent) {
        let mut state = self.state.lock().await;
        if state.events.len() == EVENT_QUEUE_DEPTH {
            // Preserve lifecycle events when output, modules and other notifications
            // fill the backlog. If it holds only lifecycle events, keep the newest.
            if !is_lifecycle_event(&event) {
                return;
            }
            if let Some(index) = state.events.iter().position(|item| !is_lifecycle_event(item)) {
                state.events.remove(index);
            } else {
                state.events.pop_front();
            }
        }
        state.events.push_back(event);
        self.changed.notify_one();
    }

    async fn recv(&self) -> Option<DapEvent> {
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            // Register before inspecting the queue so concurrent receivers
            // don't collapse several pushes into a single stored permit.
            notified.as_mut().enable();
            {
                let mut state = self.state.lock().await;
                if let Some(event) = state.events.pop_front() {
                    return Some(event);
                }
                if state.closed {
                    return None;
                }
            }
            notified.await;
        }
    }

    async fn close(&self) {
        self.state.lock().await.closed = true;
        self.changed.notify_waiters();
    }
}

fn is_lifecycle_event(event: &DapEvent) -> bool {
    matches!(
        event.event.as_str(),
        "initialized" | "stopped" | "continued" | "exited" | "terminated"
    )
}

enum DapWriterCmd {
    Frame(Vec<u8>),
    CloseStdin(oneshot::Sender<()>),
}

type DapPendingMap = Arc<Mutex<HashMap<i64, oneshot::Sender<Result<Value, LspError>>>>>;

/// Debug Adapter Protocol (DAP) session reusing VSRustium's cancellation-safe `Content-Length`
/// framing codec and child cleanup discipline.
pub struct DapSession {
    adapter_cmd: String,
    mount: Option<mounted::Mounted>,
    seq: AtomicI64,
    state: Arc<Mutex<Lifecycle>>,
    writer_tx: Mutex<Option<mpsc::Sender<DapWriterCmd>>>,
    pending: DapPendingMap,
    events: Arc<EventQueue>,
    child: Mutex<Option<Child>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl DapSession {
    /// Spawns a stdio debug adapter subprocess (e.g. `lldb-dap`, `debugpy-adapter`).
    pub fn spawn(
        adapter_cmd: impl AsRef<std::ffi::OsStr>,
        args: &[&str],
    ) -> Result<Self, LspError> {
        let adapter_cmd = adapter_cmd.as_ref();
        let mut command = Command::new(adapter_cmd);
        command.args(args);
        // Only a local adapter owns a process group. A mapped adapter is
        // reached through a transport with a separate shutdown protocol.
        #[cfg(unix)]
        command.process_group(0);
        Self::spawn_command(adapter_cmd.to_string_lossy().into_owned(), command, None)
    }

    /// Use a caller-verified stdio transport. The logical adapter name controls
    /// launch semantics only. Never look up or run a second, local adapter.
    pub fn spawn_mapped_debugpy(
        command: Command,
        workspace: WorkspaceMap,
    ) -> Result<Self, LspError> {
        if !workspace.active() {
            return Err(LspError::Closed);
        }
        Self::spawn_command(
            "debugpy-adapter".into(),
            command,
            Some(mounted::Mounted::new(workspace)),
        )
    }

    fn spawn_command(
        adapter_cmd: String,
        mut command: Command,
        mount: Option<mounted::Mounted>,
    ) -> Result<Self, LspError> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = command
            .spawn()
            .map_err(|e| LspError::Spawn { command: adapter_cmd.clone(), reason: e.to_string() })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| LspError::Protocol("failed to capture DAP stdin pipe".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| LspError::Protocol("failed to capture DAP stdout pipe".into()))?;

        let state = Arc::new(Mutex::new(Lifecycle::new(DapState::Initializing)));
        let pending: DapPendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (writer_tx, mut writer_rx) = mpsc::channel::<DapWriterCmd>(32);
        let events = Arc::new(EventQueue::default());

        let writer_span = tracing::debug_span!("dap_writer", adapter = %adapter_cmd);
        let writer_task = tokio::spawn(
            async move {
                let mut stdin_opt = Some(stdin);
                let mut frame_writer = LspFrameWriter::new();
                while let Some(cmd) = writer_rx.recv().await {
                    match cmd {
                        DapWriterCmd::Frame(payload) => {
                            let Some(pipe) = stdin_opt.as_mut() else {
                                break;
                            };
                            if frame_writer.write_frame(pipe, &payload).await.is_err() {
                                break;
                            }
                        }
                        DapWriterCmd::CloseStdin(ack) => {
                            drop(stdin_opt.take());
                            let _ = ack.send(());
                            break;
                        }
                    }
                }
                drop(stdin_opt);
            }
            .instrument(writer_span),
        );

        let reader_events = Arc::clone(&events);
        let reader_pending = Arc::clone(&pending);
        let reader_state = Arc::clone(&state);
        let reader_span = tracing::debug_span!("dap_reader", adapter = %adapter_cmd);
        let reader_task = tokio::spawn(
            async move {
                let mut stdout = stdout;
                let mut frame_reader = LspFrameReader::default();
                while let Ok(Some(payload)) = frame_reader.read_frame(&mut stdout).await {
                    handle_dap_message(&payload, &reader_pending, &reader_events, &reader_state)
                        .await;
                }
                reader_state.lock().await.transition(DapState::Terminated);
                reader_events.close().await;
                let entries: Vec<_> = reader_pending.lock().await.drain().collect();
                for (_, tx) in entries {
                    let _ = tx.send(Err(LspError::Closed));
                }
            }
            .instrument(reader_span),
        );

        Ok(Self {
            adapter_cmd,
            mount,
            seq: AtomicI64::new(1),
            state,
            writer_tx: Mutex::new(Some(writer_tx)),
            pending,
            events,
            child: Mutex::new(Some(child)),
            tasks: Mutex::new(vec![writer_task, reader_task]),
        })
    }

    /// Returns the adapter command name.
    #[must_use]
    pub fn adapter_cmd(&self) -> &str {
        &self.adapter_cmd
    }

    /// Covers both the built-in command and an explicitly resolved executable.
    #[must_use]
    pub fn is_debugpy(&self) -> bool {
        Path::new(&self.adapter_cmd)
            .file_stem()
            .is_some_and(|name| name.eq_ignore_ascii_case("debugpy-adapter"))
    }

    /// The stdio child transports DAP to an adapter inside a mapped workspace.
    #[must_use]
    pub fn is_mapped(&self) -> bool {
        self.mount.is_some()
    }

    /// Returns the current lifecycle state.
    pub async fn state(&self) -> DapState {
        self.state.lock().await.state
    }

    /// Receives the next event emitted by the adapter, if still open.
    pub async fn next_event(&self) -> Option<DapEvent> {
        let mut event = self.events.recv().await?;
        if let Some(mount) = &self.mount {
            mount.event(&mut event.body);
        }
        Some(event)
    }

    /// Sends DAP `initialize`.
    pub async fn initialize(&self) -> Result<Value, LspError> {
        let body = self
            .request(
                "initialize",
                json!({
                    "adapterID": "vsrustium",
                    "clientID": "vsrustium",
                    "clientName": "VSRustium",
                    "linesStartAt1": true,
                    "columnsStartAt1": true,
                    "pathFormat": "path"
                }),
            )
            .await?;
        let mut lifecycle = self.state.lock().await;
        if lifecycle.state == DapState::Initializing {
            lifecycle.transition(DapState::Ready);
        }
        Ok(body)
    }

    /// Sends DAP `launch`.
    pub async fn launch(&self, config: &DapLaunchConfig) -> Result<Value, LspError> {
        self.launch_target(config, None).await
    }

    /// Runs a built-in Python snippet under debugpy. `program` is the selected
    /// interpreter. Variable input belongs in `args`, never in the snippet.
    pub async fn launch_python_code(
        &self,
        config: &DapLaunchConfig,
        code: &'static str,
    ) -> Result<Value, LspError> {
        if self.mount.is_some() || !self.is_debugpy() || !config.program.is_absolute() {
            return Err(LspError::Protocol(
                "Python code requires debugpy and an absolute interpreter path".into(),
            ));
        }
        self.launch_target(config, Some(code)).await
    }

    async fn launch_target(
        &self,
        config: &DapLaunchConfig,
        code: Option<&'static str>,
    ) -> Result<Value, LspError> {
        let body =
            self.request("launch", launch_arguments(config, self.is_debugpy(), code)).await?;
        let mut lifecycle = self.state.lock().await;
        if lifecycle.state == DapState::Ready {
            lifecycle.transition(DapState::Running);
        }
        Ok(body)
    }

    /// Signals that the client has finished sending its initial breakpoints.
    pub async fn configuration_done(&self) -> Result<Value, LspError> {
        self.request("configurationDone", json!({})).await
    }

    /// Sends DAP `setBreakpoints` for a single source file (plain line breakpoints).
    pub async fn set_breakpoints(
        &self,
        source_path: &Path,
        lines: &[usize],
    ) -> Result<Vec<DapBreakpoint>, LspError> {
        let specs: Vec<DapBreakpointSpec> =
            lines.iter().map(|line| DapBreakpointSpec::new(*line)).collect();
        self.set_breakpoints_spec(source_path, &specs).await
    }

    /// Sends DAP `setBreakpoints` with optional `condition`, `hitCondition`, and
    /// `logMessage` per breakpoint (logpoints when `log_message` is set).
    pub async fn set_breakpoints_spec(
        &self,
        source_path: &Path,
        specs: &[DapBreakpointSpec],
    ) -> Result<Vec<DapBreakpoint>, LspError> {
        if self.mount.is_some() && source_path.to_str().is_none() {
            return Err(LspError::Protocol("Mounted breakpoint paths must be UTF-8".into()));
        }
        let breakpoints: Vec<Value> = specs.iter().map(breakpoint_spec_to_json).collect();
        let body = self
            .request(
                "setBreakpoints",
                json!({
                    "source": { "path": source_path.to_string_lossy() },
                    "breakpoints": breakpoints
                }),
            )
            .await?;
        Ok(parse_dap_breakpoints(&body))
    }

    /// Requests the current thread list.
    pub async fn threads(&self) -> Result<Vec<DapThread>, LspError> {
        let body = self.request("threads", json!({})).await?;
        let threads = body
            .get("threads")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| {
                        Some(DapThread {
                            id: t.get("id")?.as_i64()?,
                            name: t.get("name")?.as_str()?.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(threads)
    }

    /// Requests stack frames for `thread_id`.
    pub async fn stack_trace(&self, thread_id: i64) -> Result<Vec<DapStackFrame>, LspError> {
        let body = self.request("stackTrace", json!({ "threadId": thread_id })).await?;
        let frames = body
            .get("stackFrames")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|f| {
                        Some(DapStackFrame {
                            id: f.get("id")?.as_i64()?,
                            name: f.get("name")?.as_str()?.to_string(),
                            source_path: f
                                .get("source")
                                .and_then(|s| s.get("path"))
                                .and_then(Value::as_str)
                                .map(PathBuf::from),
                            line: usize::try_from(
                                f.get("line").and_then(Value::as_u64).unwrap_or(0),
                            )
                            .unwrap_or(0),
                            column: usize::try_from(
                                f.get("column").and_then(Value::as_u64).unwrap_or(0),
                            )
                            .unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(frames)
    }

    /// Requests variable scopes for a stack frame.
    pub async fn scopes(&self, frame_id: i64) -> Result<Vec<DapScope>, LspError> {
        let body = self.request("scopes", json!({ "frameId": frame_id })).await?;
        let scopes = body
            .get("scopes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|s| {
                        Some(DapScope {
                            name: s.get("name")?.as_str()?.to_string(),
                            variables_reference: s
                                .get("variablesReference")
                                .and_then(Value::as_i64)
                                .unwrap_or(0),
                            expensive: s.get("expensive").and_then(Value::as_bool).unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(scopes)
    }

    /// Requests variables under a `variablesReference` handle.
    pub async fn variables(&self, variables_reference: i64) -> Result<Vec<DapVariable>, LspError> {
        let body =
            self.request("variables", json!({ "variablesReference": variables_reference })).await?;
        let vars = body
            .get("variables")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| {
                        Some(DapVariable {
                            name: v.get("name")?.as_str()?.to_string(),
                            value: v.get("value")?.as_str()?.to_string(),
                            kind: v.get("type").and_then(Value::as_str).map(ToString::to_string),
                            variables_reference: v
                                .get("variablesReference")
                                .and_then(Value::as_i64)
                                .unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(vars)
    }

    /// Evaluates an expression in the debuggee (e.g. from the Debug Console REPL).
    pub async fn evaluate(
        &self,
        expression: &str,
        frame_id: Option<i64>,
        context: Option<&str>,
    ) -> Result<DapEvaluateResult, LspError> {
        let mut args = json!({
            "expression": expression,
            "context": context.unwrap_or("repl"),
        });
        if let Some(id) = frame_id {
            args["frameId"] = Value::Number(id.into());
        }
        let body = self.request("evaluate", args).await?;
        Ok(DapEvaluateResult {
            result: body.get("result").and_then(Value::as_str).unwrap_or("").to_string(),
            kind: body.get("type").and_then(Value::as_str).map(ToString::to_string),
            variables_reference: body
                .get("variablesReference")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        })
    }

    /// Continues execution for `thread_id`.
    pub async fn continue_exec(&self, thread_id: i64) -> Result<Value, LspError> {
        self.resume("continue", thread_id).await
    }

    async fn resume(&self, command: &str, thread_id: i64) -> Result<Value, LspError> {
        let revision = self.state.lock().await.revision;
        let body = self.request(command, json!({ "threadId": thread_id })).await?;
        // A successful request implies continued unless the reader has already
        // observed a newer lifecycle event (including a stop before the reply).
        let mut lifecycle = self.state.lock().await;
        if lifecycle.revision == revision {
            lifecycle.transition(DapState::Running);
        }
        Ok(body)
    }

    /// Steps over (`next`) for `thread_id`.
    pub async fn step_over(&self, thread_id: i64) -> Result<Value, LspError> {
        self.resume("next", thread_id).await
    }

    /// Alias for [`DapSession::step_over`] (`next`).
    pub async fn next(&self, thread_id: i64) -> Result<Value, LspError> {
        self.step_over(thread_id).await
    }

    /// Steps into (`stepIn`) for `thread_id`.
    pub async fn step_in(&self, thread_id: i64) -> Result<Value, LspError> {
        self.resume("stepIn", thread_id).await
    }

    /// Steps out (`stepOut`) for `thread_id`.
    pub async fn step_out(&self, thread_id: i64) -> Result<Value, LspError> {
        self.resume("stepOut", thread_id).await
    }

    /// Pauses execution of `thread_id`; the adapter reports a `stopped` event.
    pub async fn pause(&self, thread_id: i64) -> Result<Value, LspError> {
        self.request("pause", json!({ "threadId": thread_id })).await
    }

    /// Requests graceful adapter disconnect.
    pub async fn disconnect(&self) -> Result<Value, LspError> {
        self.request("disconnect", json!({ "terminateDebuggee": true })).await
    }

    /// Sends a raw DAP request and waits for its matching response.
    pub async fn request(&self, command: &str, mut arguments: Value) -> Result<Value, LspError> {
        if let Some(mount) = &self.mount {
            if !mount.outgoing(command, &mut arguments)? {
                return Ok(json!({"breakpoints":[]}));
            }
        }
        let source = if self.mount.is_some() && command == "setBreakpoints" {
            arguments["source"]["path"].as_str().map(PathBuf::from)
        } else {
            None
        };
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(seq, tx);

        let exchange = async {
            let payload = encode_dap_request(seq, command, arguments)?;
            let writer = self.writer_tx.lock().await.clone().ok_or(LspError::Closed)?;
            writer.send(DapWriterCmd::Frame(payload)).await.map_err(|_| LspError::Closed)?;
            rx.await.map_err(|_| LspError::Closed)?
        };
        let timeout = request_timeout(command);
        let result = match tokio::time::timeout(timeout, exchange).await {
            Ok(result) => result,
            Err(_) => {
                Err(LspError::Timeout(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)))
            }
        };
        if result.is_err() {
            self.pending.lock().await.remove(&seq);
        }
        let mut body = result?;
        if let Some(mount) = &self.mount {
            mount.incoming(command, source.as_deref(), &mut body)?;
        }
        Ok(body)
    }
}

fn launch_arguments(config: &DapLaunchConfig, debugpy: bool, code: Option<&str>) -> Value {
    let env: serde_json::Map<String, Value> =
        config.env.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
    let mut args = json!({
        "name": config.name,
        "args": config.args,
        "stopOnEntry": config.stop_on_entry,
        "env": env
    });
    if let Some(cwd) = &config.cwd {
        args["cwd"] = json!(cwd.to_string_lossy());
    }
    if let Some(code) = code {
        args["python"] = json!([config.program.to_string_lossy()]);
        args["code"] = json!(code);
        args["subProcess"] = json!(false);
    } else {
        args["program"] = json!(config.program.to_string_lossy());
    }
    if debugpy {
        args["console"] = json!("internalConsole");
    }
    args
}

/// Serializes a DAP request envelope (`seq`, `type`, `command`, `arguments`).
fn encode_dap_request(seq: i64, command: &str, arguments: Value) -> Result<Vec<u8>, LspError> {
    Ok(serde_json::to_vec(&json!({
        "seq": seq,
        "type": "request",
        "command": command,
        "arguments": arguments
    }))?)
}

/// Serializes one client-requested breakpoint, omitting unset optional fields.
fn breakpoint_spec_to_json(spec: &DapBreakpointSpec) -> Value {
    let mut obj = json!({ "line": spec.line });
    if let Some(condition) = &spec.condition {
        obj["condition"] = Value::String(condition.clone());
    }
    if let Some(hit_condition) = &spec.hit_condition {
        obj["hitCondition"] = Value::String(hit_condition.clone());
    }
    if let Some(log_message) = &spec.log_message {
        obj["logMessage"] = Value::String(log_message.clone());
    }
    obj
}

/// Parses the `breakpoints` array of a DAP `setBreakpoints` response body.
fn parse_dap_breakpoints(body: &Value) -> Vec<DapBreakpoint> {
    body.get("breakpoints")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|bp| DapBreakpoint {
                    id: bp.get("id").and_then(Value::as_i64),
                    verified: bp.get("verified").and_then(Value::as_bool).unwrap_or(false),
                    line: usize::try_from(bp.get("line").and_then(Value::as_u64).unwrap_or(0))
                        .unwrap_or(0),
                    source_path: bp
                        .get("source")
                        .and_then(|s| s.get("path"))
                        .and_then(Value::as_str)
                        .map(PathBuf::from),
                    message: bp.get("message").and_then(Value::as_str).map(ToString::to_string),
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn handle_dap_message(
    payload: &[u8],
    pending: &DapPendingMap,
    events: &EventQueue,
    state: &Arc<Mutex<Lifecycle>>,
) {
    let Ok(msg) = serde_json::from_slice::<Value>(payload) else {
        return;
    };
    match msg.get("type").and_then(Value::as_str) {
        Some("response") => {
            if let Some(seq) = msg.get("request_seq").and_then(Value::as_i64) {
                if let Some(tx) = pending.lock().await.remove(&seq) {
                    if msg.get("success").and_then(Value::as_bool).unwrap_or(false) {
                        let body = msg.get("body").cloned().unwrap_or(Value::Null);
                        let _ = tx.send(Ok(body));
                    } else {
                        let message = msg
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("DAP request failed")
                            .to_string();
                        let _ = tx.send(Err(LspError::Rpc { code: -1, message }));
                    }
                }
            }
        }
        Some("event") => {
            let event = msg.get("event").and_then(Value::as_str).unwrap_or("").to_string();
            let body = msg.get("body").cloned().unwrap_or(Value::Null);
            match event.as_str() {
                "stopped" => state.lock().await.transition(DapState::Stopped),
                "continued" => state.lock().await.transition(DapState::Running),
                "terminated" | "exited" => state.lock().await.transition(DapState::Terminated),
                _ => {}
            }
            events.push(DapEvent { event, body }).await;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_initialize_and_launch_get_cold_start_deadlines() {
        assert_eq!(request_timeout("initialize"), Duration::from_secs(30));
        assert_eq!(request_timeout("launch"), Duration::from_secs(30));
        for request in ["setBreakpoints", "configurationDone", "threads", "next", "disconnect"] {
            assert_eq!(request_timeout(request), Duration::from_secs(10));
        }
    }

    #[test]
    fn launch_arguments_preserve_strings_and_omit_missing_cwd() {
        let config = DapLaunchConfig {
            name: "Run".into(),
            program: PathBuf::from("script.py"),
            args: vec!["a b".into(), "".into()],
            cwd: None,
            stop_on_entry: true,
            env: vec![("KEY".into(), "x=y".into())],
        };
        assert_eq!(
            launch_arguments(&config, true, None),
            json!({
                "name":"Run", "program":"script.py", "args":["a b",""],
                "stopOnEntry":true, "env":{"KEY":"x=y"}, "console":"internalConsole"
            })
        );
        let config = DapLaunchConfig { cwd: Some(PathBuf::from("project")), ..config };
        let args = launch_arguments(&config, false, None);
        assert_eq!(args["cwd"], "project");
        assert!(args.get("console").is_none());
    }

    #[test]
    fn debugpy_code_keeps_the_interpreter_and_test_id_out_of_the_script() {
        let config = DapLaunchConfig {
            name: "Debug Test".into(),
            program: PathBuf::from("env with spaces/python"),
            args: vec!["pytest".into(), "debug".into(), "test.py::test_x[a :: --bad]".into()],
            cwd: Some("test project".into()),
            stop_on_entry: false,
            env: vec![],
        };
        assert_eq!(
            launch_arguments(&config, true, Some("import sys")),
            json!({
                "name":"Debug Test", "python":["env with spaces/python"], "code":"import sys",
                "args":["pytest","debug","test.py::test_x[a :: --bad]"], "cwd":"test project",
                "stopOnEntry":false, "env":{}, "console":"internalConsole", "subProcess":false
            })
        );
    }

    #[test]
    fn breakpoint_spec_json_omits_unset_optional_fields() {
        let spec = DapBreakpointSpec::new(42);
        let obj = breakpoint_spec_to_json(&spec);
        assert_eq!(obj, json!({ "line": 42 }));
        assert!(obj.get("condition").is_none());
        assert!(obj.get("hitCondition").is_none());
        assert!(obj.get("logMessage").is_none());
    }

    #[test]
    fn breakpoint_spec_json_includes_conditions_and_log_message() {
        let spec = DapBreakpointSpec::new(7)
            .with_condition("x > 1")
            .with_hit_condition(">= 3")
            .with_log_message("hit {x}");
        let obj = breakpoint_spec_to_json(&spec);
        assert_eq!(
            obj,
            json!({
                "line": 7,
                "condition": "x > 1",
                "hitCondition": ">= 3",
                "logMessage": "hit {x}"
            })
        );
    }

    #[test]
    fn parse_breakpoints_handles_full_and_minimal_entries() {
        let body = json!({
            "breakpoints": [
                {
                    "id": 1,
                    "verified": true,
                    "line": 3,
                    "source": { "path": "/tmp/main.rs" },
                    "message": "conditional"
                },
                { "line": 7 }
            ]
        });
        let parsed = parse_dap_breakpoints(&body);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, Some(1));
        assert!(parsed[0].verified);
        assert_eq!(parsed[0].line, 3);
        assert_eq!(parsed[0].source_path, Some(PathBuf::from("/tmp/main.rs")));
        assert_eq!(parsed[0].message.as_deref(), Some("conditional"));
        assert_eq!(parsed[1].id, None);
        assert!(!parsed[1].verified);
        assert_eq!(parsed[1].line, 7);
        assert_eq!(parsed[1].source_path, None);
        assert_eq!(parsed[1].message, None);
    }

    #[test]
    fn parse_breakpoints_defaults_on_missing_or_invalid_body() {
        assert!(parse_dap_breakpoints(&json!({})).is_empty());
        assert!(parse_dap_breakpoints(&json!({ "breakpoints": "nope" })).is_empty());
        assert!(parse_dap_breakpoints(&Value::Null).is_empty());
    }

    #[test]
    fn encode_request_builds_dap_envelope() {
        let payload = encode_dap_request(5, "pause", json!({ "threadId": 1 })).expect("encode");
        let msg: Value = serde_json::from_slice(&payload).expect("parse payload");
        assert_eq!(msg["seq"], 5);
        assert_eq!(msg["type"], "request");
        assert_eq!(msg["command"], "pause");
        assert_eq!(msg["arguments"], json!({ "threadId": 1 }));
    }

    #[tokio::test]
    async fn handle_message_routes_success_response_to_pending_request() {
        let pending: DapPendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (tx, rx) = oneshot::channel();
        pending.lock().await.insert(9, tx);
        let events = EventQueue::default();
        let state = Arc::new(Mutex::new(Lifecycle::new(DapState::Ready)));

        let payload = serde_json::to_vec(&json!({
            "seq": 1,
            "type": "response",
            "request_seq": 9,
            "success": true,
            "command": "threads",
            "body": { "threads": [] }
        }))
        .expect("serialize");
        handle_dap_message(&payload, &pending, &events, &state).await;

        let body = rx.await.expect("response delivered").expect("success body");
        assert_eq!(body, json!({ "threads": [] }));
        assert!(pending.lock().await.is_empty());
    }

    #[tokio::test]
    async fn handle_message_routes_failure_response_as_rpc_error() {
        let pending: DapPendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (tx, rx) = oneshot::channel();
        pending.lock().await.insert(3, tx);
        let events = EventQueue::default();
        let state = Arc::new(Mutex::new(Lifecycle::new(DapState::Ready)));

        let payload = serde_json::to_vec(&json!({
            "seq": 1,
            "type": "response",
            "request_seq": 3,
            "success": false,
            "command": "pause",
            "message": "not paused"
        }))
        .expect("serialize");
        handle_dap_message(&payload, &pending, &events, &state).await;

        let err = rx.await.expect("response delivered").expect_err("failure expected");
        assert!(matches!(err, LspError::Rpc { message, .. } if message == "not paused"));
    }

    #[tokio::test]
    async fn handle_message_updates_state_and_forwards_events() {
        let pending: DapPendingMap = Arc::new(Mutex::new(HashMap::new()));
        let events = EventQueue::default();
        let state = Arc::new(Mutex::new(Lifecycle::new(DapState::Running)));

        let stopped = serde_json::to_vec(&json!({
            "seq": 1,
            "type": "event",
            "event": "stopped",
            "body": { "reason": "pause" }
        }))
        .expect("serialize");
        handle_dap_message(&stopped, &pending, &events, &state).await;
        assert_eq!(state.lock().await.state, DapState::Stopped);
        let event = events.recv().await.expect("stopped event forwarded");
        assert_eq!(event.event, "stopped");
        assert_eq!(event.body["reason"], "pause");

        let terminated = serde_json::to_vec(&json!({
            "seq": 2,
            "type": "event",
            "event": "terminated",
            "body": {}
        }))
        .expect("serialize");
        handle_dap_message(&terminated, &pending, &events, &state).await;
        assert_eq!(state.lock().await.state, DapState::Terminated);
    }

    #[tokio::test]
    async fn lifecycle_events_survive_a_full_notification_queue() {
        let events = EventQueue::default();
        for _ in 0..EVENT_QUEUE_DEPTH {
            events.push(DapEvent { event: "module".into(), body: Value::Null }).await;
        }
        events.push(DapEvent { event: "stopped".into(), body: Value::Null }).await;
        events.close().await;

        for _ in 0..EVENT_QUEUE_DEPTH - 1 {
            assert_eq!(events.recv().await.expect("module event").event, "module");
        }
        assert_eq!(events.recv().await.expect("lifecycle event").event, "stopped");
        assert!(events.recv().await.is_none());
    }

    #[tokio::test]
    async fn handle_message_ignores_malformed_payloads() {
        let pending: DapPendingMap = Arc::new(Mutex::new(HashMap::new()));
        let events = EventQueue::default();
        let state = Arc::new(Mutex::new(Lifecycle::new(DapState::Ready)));

        handle_dap_message(b"not json", &pending, &events, &state).await;
        assert!(events.state.lock().await.events.is_empty());
        assert_eq!(state.lock().await.state, DapState::Ready);
    }
}
