use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::task::JoinHandle;
use tracing::Instrument;

use crate::codec::{LspFrameReader, LspFrameWriter};
use crate::error::LspError;
use crate::servers::find_in_path;

const DEFAULT_DAP_TIMEOUT: Duration = Duration::from_secs(10);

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
        command: "debugpy",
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

/// Source breakpoint specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DapBreakpoint {
    pub id: Option<i64>,
    pub verified: bool,
    pub line: usize,
    pub source_path: Option<PathBuf>,
    pub message: Option<String>,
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

enum DapWriterCmd {
    Frame(Vec<u8>),
    CloseStdin(oneshot::Sender<()>),
}

type DapPendingMap = Arc<Mutex<HashMap<i64, oneshot::Sender<Result<Value, LspError>>>>>;

/// Debug Adapter Protocol (DAP) session reusing VSRustium's cancellation-safe `Content-Length`
/// framing codec and child cleanup discipline.
pub struct DapSession {
    adapter_cmd: String,
    seq: AtomicI64,
    state: Arc<Mutex<DapState>>,
    writer_tx: Mutex<Option<mpsc::Sender<DapWriterCmd>>>,
    pending: DapPendingMap,
    events_rx: Mutex<mpsc::Receiver<DapEvent>>,
    child: Mutex<Option<Child>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl DapSession {
    /// Spawns a debug adapter subprocess (e.g. `lldb-dap`, `codelldb`, `debugpy`).
    pub fn spawn(adapter_cmd: impl Into<String>, args: &[&str]) -> Result<Self, LspError> {
        let adapter_cmd = adapter_cmd.into();
        let mut command = Command::new(&adapter_cmd);
        command
            .args(args)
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

        let state = Arc::new(Mutex::new(DapState::Initializing));
        let pending: DapPendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (writer_tx, mut writer_rx) = mpsc::channel::<DapWriterCmd>(32);
        let (events_tx, events_rx) = mpsc::channel::<DapEvent>(64);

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

        let reader_pending = Arc::clone(&pending);
        let reader_state = Arc::clone(&state);
        let reader_span = tracing::debug_span!("dap_reader", adapter = %adapter_cmd);
        let reader_task = tokio::spawn(
            async move {
                let mut stdout = stdout;
                let mut frame_reader = LspFrameReader::default();
                while let Ok(Some(payload)) = frame_reader.read_frame(&mut stdout).await {
                    handle_dap_message(&payload, &reader_pending, &events_tx, &reader_state).await;
                }
                *reader_state.lock().await = DapState::Terminated;
                let entries: Vec<_> = reader_pending.lock().await.drain().collect();
                for (_, tx) in entries {
                    let _ = tx.send(Err(LspError::Closed));
                }
            }
            .instrument(reader_span),
        );

        Ok(Self {
            adapter_cmd,
            seq: AtomicI64::new(1),
            state,
            writer_tx: Mutex::new(Some(writer_tx)),
            pending,
            events_rx: Mutex::new(events_rx),
            child: Mutex::new(Some(child)),
            tasks: Mutex::new(vec![writer_task, reader_task]),
        })
    }

    /// Returns the adapter command name.
    #[must_use]
    pub fn adapter_cmd(&self) -> &str {
        &self.adapter_cmd
    }

    /// Returns the current lifecycle state.
    pub async fn state(&self) -> DapState {
        *self.state.lock().await
    }

    /// Receives the next event emitted by the adapter, if still open.
    pub async fn next_event(&self) -> Option<DapEvent> {
        self.events_rx.lock().await.recv().await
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
        *self.state.lock().await = DapState::Ready;
        Ok(body)
    }

    /// Sends DAP `launch`.
    pub async fn launch(&self, config: &DapLaunchConfig) -> Result<Value, LspError> {
        let env_map: serde_json::Map<String, Value> =
            config.env.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
        let body = self
            .request(
                "launch",
                json!({
                    "name": config.name,
                    "program": config.program.to_string_lossy(),
                    "args": config.args,
                    "cwd": config.cwd.as_ref().map(|p| p.to_string_lossy().to_string()),
                    "stopOnEntry": config.stop_on_entry,
                    "env": env_map
                }),
            )
            .await?;
        *self.state.lock().await = DapState::Running;
        Ok(body)
    }

    /// Sends DAP `setBreakpoints` for a single source file.
    pub async fn set_breakpoints(
        &self,
        source_path: &Path,
        lines: &[usize],
    ) -> Result<Vec<DapBreakpoint>, LspError> {
        let breakpoints: Vec<Value> = lines.iter().map(|line| json!({ "line": line })).collect();
        let body = self
            .request(
                "setBreakpoints",
                json!({
                    "source": { "path": source_path.to_string_lossy() },
                    "breakpoints": breakpoints
                }),
            )
            .await?;
        let parsed = body
            .get("breakpoints")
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
            .unwrap_or_default();
        Ok(parsed)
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
        let body = self.request("continue", json!({ "threadId": thread_id })).await?;
        *self.state.lock().await = DapState::Running;
        Ok(body)
    }

    /// Steps over (`next`) for `thread_id`.
    pub async fn next(&self, thread_id: i64) -> Result<Value, LspError> {
        self.request("next", json!({ "threadId": thread_id })).await
    }

    /// Steps into (`stepIn`) for `thread_id`.
    pub async fn step_in(&self, thread_id: i64) -> Result<Value, LspError> {
        self.request("stepIn", json!({ "threadId": thread_id })).await
    }

    /// Steps out (`stepOut`) for `thread_id`.
    pub async fn step_out(&self, thread_id: i64) -> Result<Value, LspError> {
        self.request("stepOut", json!({ "threadId": thread_id })).await
    }

    /// Requests graceful adapter disconnect.
    pub async fn disconnect(&self) -> Result<Value, LspError> {
        self.request("disconnect", json!({ "terminateDebuggee": true })).await
    }

    /// Sends a raw DAP request and waits for its matching response.
    pub async fn request(&self, command: &str, arguments: Value) -> Result<Value, LspError> {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(seq, tx);

        let payload = serde_json::to_vec(&json!({
            "seq": seq,
            "type": "request",
            "command": command,
            "arguments": arguments
        }))?;

        let sender = self.writer_tx.lock().await.clone();
        let Some(writer_tx) = sender else {
            self.pending.lock().await.remove(&seq);
            return Err(LspError::Closed);
        };
        if writer_tx.send(DapWriterCmd::Frame(payload)).await.is_err() {
            self.pending.lock().await.remove(&seq);
            return Err(LspError::Closed);
        }

        match tokio::time::timeout(DEFAULT_DAP_TIMEOUT, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(LspError::Closed),
            Err(_) => {
                self.pending.lock().await.remove(&seq);
                Err(LspError::Timeout(
                    u64::try_from(DEFAULT_DAP_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
                ))
            }
        }
    }

    /// Closes stdin, waits briefly for adapter exit, and kills + reaps on timeout.
    pub async fn shutdown(&self) -> Result<(), LspError> {
        let _ = self.disconnect().await;

        let sender = self.writer_tx.lock().await.take();
        if let Some(tx) = sender {
            let (ack_tx, ack_rx) = oneshot::channel();
            if tx.send(DapWriterCmd::CloseStdin(ack_tx)).await.is_ok() {
                let _ = tokio::time::timeout(Duration::from_secs(1), ack_rx).await;
            }
        }

        let mut child_guard = self.child.lock().await;
        if let Some(mut child) = child_guard.take() {
            if tokio::time::timeout(Duration::from_secs(2), child.wait()).await.is_err() {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            }
        }

        let tasks = std::mem::take(&mut *self.tasks.lock().await);
        for task in tasks {
            let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
        }
        *self.state.lock().await = DapState::Terminated;
        Ok(())
    }
}

async fn handle_dap_message(
    payload: &[u8],
    pending: &DapPendingMap,
    events_tx: &mpsc::Sender<DapEvent>,
    state: &Arc<Mutex<DapState>>,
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
                "stopped" => *state.lock().await = DapState::Stopped,
                "continued" => *state.lock().await = DapState::Running,
                "terminated" | "exited" => *state.lock().await = DapState::Terminated,
                _ => {}
            }
            let _ = events_tx.try_send(DapEvent { event, body });
        }
        _ => {}
    }
}
