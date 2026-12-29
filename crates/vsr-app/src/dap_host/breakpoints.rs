//! Order source replacements and execution controls within one DAP session.
//! A Continue clicked immediately after Apply must see the new breakpoints.
use super::{adapter_path, DapHostMessage};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use tokio::sync::mpsc;
use vsr_lsp::{DapBreakpoint, DapBreakpointSpec, DapSession};

#[cfg(test)]
mod tests;

type Sources = BTreeMap<PathBuf, Vec<DapBreakpointSpec>>;

pub(super) enum Request {
    Replace(PathBuf, Vec<DapBreakpointSpec>, u64),
    Control(&'static str, i64, u64),
}

pub(super) struct Requests {
    initial: BTreeMap<PathBuf, (Vec<DapBreakpointSpec>, u64)>,
    rx: mpsc::UnboundedReceiver<Request>,
    deferred: Option<Request>,
}

impl Requests {
    pub fn new(initial: Sources) -> (mpsc::UnboundedSender<Request>, Self) {
        let (tx, rx) = mpsc::unbounded_channel();
        let initial = initial.into_iter().map(|(path, specs)| (path, (specs, 0))).collect();
        (tx, Self { initial, rx, deferred: None })
    }

    /// Merge edits made while waiting for initialized, including empty replacements.
    pub fn merge_pending(&mut self) -> bool {
        if self.deferred.is_none() {
            while let Ok(request) = self.rx.try_recv() {
                match request {
                    Request::Replace(path, specs, revision) => {
                        self.initial.insert(path, (specs, revision));
                    }
                    other => {
                        self.deferred = Some(other);
                        break;
                    }
                }
            }
        }
        !self.initial.is_empty()
    }

    pub fn next_source(&mut self) -> Option<(PathBuf, (Vec<DapBreakpointSpec>, u64))> {
        self.merge_pending();
        self.initial.pop_first()
    }

    pub async fn recv(&mut self) -> Option<Request> {
        if let Some(request) = self.deferred.take() {
            return Some(request);
        }
        self.rx.recv().await
    }
}

fn unsupported(spec: &DapBreakpointSpec, capabilities: &Value) -> Option<&'static str> {
    for (used, key, kind) in [
        (spec.condition.is_some(), "supportsConditionalBreakpoints", "conditional breakpoints"),
        (spec.hit_condition.is_some(), "supportsHitConditionalBreakpoints", "hit counts"),
        (spec.log_message.is_some(), "supportsLogPoints", "logpoints"),
    ] {
        if used && capabilities[key].as_bool() != Some(true) {
            return Some(kind);
        }
    }
    None
}

pub(super) async fn install(
    session: &DapSession,
    generation: u64,
    capabilities: &Value,
    source_path: PathBuf,
    requested: Vec<DapBreakpointSpec>,
    revision: u64,
) -> Result<DapHostMessage, String> {
    let path = adapter_path(session, &source_path)?;
    let supported: Vec<_> = requested
        .iter()
        .filter(|spec| unsupported(spec, capabilities).is_none())
        .cloned()
        .collect();
    // DAP replaces a whole file. Send [] even when its last regular stop was
    // changed to an unsupported condition. Never strip an unsupported field.
    let mut reply = session
        .set_breakpoints_spec(&path, &supported)
        .await
        .map_err(|err| format!("setBreakpoints failed for {}: {err}", path.display()))?
        .into_iter();
    if supported.is_empty() && !reply.as_slice().is_empty() {
        return Err(format!("Adapter reported breakpoints after clearing {}", path.display()));
    }
    let breakpoints = requested
        .iter()
        .map(|spec| {
            let message = if let Some(kind) = unsupported(spec, capabilities) {
                format!("Skipped. This adapter does not support {kind}.")
            } else if let Some(point) = reply.next() {
                return point;
            } else {
                "No breakpoint response from the adapter.".to_owned()
            };
            DapBreakpoint {
                id: None,
                line: spec.line,
                verified: false,
                source_path: None,
                message: Some(message),
            }
        })
        .collect();
    Ok(DapHostMessage::BreakpointsSet { generation, revision, source_path, requested, breakpoints })
}

impl Request {
    pub async fn execute(
        self,
        session: &DapSession,
        generation: u64,
        capabilities: &Value,
    ) -> DapHostMessage {
        match self {
            Self::Replace(path, specs, revision) => {
                install(session, generation, capabilities, path.clone(), specs, revision)
                    .await
                    .unwrap_or_else(|message| DapHostMessage::BreakpointsFailed {
                        generation,
                        revision,
                        source_path: path,
                        message,
                    })
            }
            Self::Control(command, thread, revision) => {
                let result = match command {
                    "continue" => session.continue_exec(thread).await,
                    "next" => session.step_over(thread).await,
                    "stepIn" => session.step_in(thread).await,
                    "stepOut" => session.step_out(thread).await,
                    "pause" => session.pause(thread).await,
                    _ => {
                        return DapHostMessage::Error {
                            generation,
                            message: "Unknown debug control".into(),
                        }
                    }
                };
                DapHostMessage::ControlResult {
                    generation,
                    revision,
                    command: command.into(),
                    result: result.map(|_| ()).map_err(|e| e.to_string()),
                }
            }
        }
    }
}
