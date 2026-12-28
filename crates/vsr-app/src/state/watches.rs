//! Watches belong to one debug session. Only expressions explicitly committed
//! in the Watch editor enter the evaluation queue.
use super::{DapState, VsrAppState};
use std::sync::{Arc, Weak};
use vsr_lsp::DapEvaluateResult;

#[cfg(test)]
mod tests;

pub(crate) const LIMIT: usize = 16;
const MAX_EXPRESSION: usize = 1024;
const MAX_DISPLAY: usize = 2048;

#[derive(Debug, Clone, Default)]
pub(crate) struct Watches {
    pub rows: Vec<Row>,
    pub draft: Option<Draft>,
    serial: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct Draft {
    pub id: Option<u64>,
    pub serial: u64,
    pub text: String,
    pub focus: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub id: u64,
    pub expression: String,
    pub status: Status,
}

#[derive(Debug, Clone)]
pub(crate) enum Status {
    Idle,
    Queued,
    Evaluating(Arc<()>),
    Value(String),
    Error(String),
}

fn bounded(text: &str) -> String {
    if text.len() <= MAX_DISPLAY {
        return text.to_owned();
    }
    let mut end = MAX_DISPLAY;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

impl Watches {
    pub fn edit(&mut self, id: Option<u64>) {
        let text = match id {
            Some(id) => {
                let Some(row) = self.rows.iter().find(|r| r.id == id) else { return };
                row.expression.clone()
            }
            None if self.rows.len() < LIMIT => String::new(),
            None => return,
        };
        self.serial += 1;
        self.draft = Some(Draft { id, serial: self.serial, text, focus: true });
    }

    pub fn validate(&self, draft: &Draft) -> Result<(), &'static str> {
        let text = draft.text.trim();
        if draft.text.len() > MAX_EXPRESSION {
            return Err("Use at most 1,024 UTF-8 bytes.");
        }
        if draft.text.chars().any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}')) {
            return Err("Enter one line without control characters.");
        }
        if text.is_empty() {
            return Err("Enter an expression.");
        }
        if self.rows.iter().any(|row| Some(row.id) != draft.id && row.expression == text) {
            return Err("Already watching this expression.");
        }
        if let Some(id) = draft.id {
            if !self.rows.iter().any(|row| row.id == id) {
                return Err("This watch was removed.");
            }
        } else if self.rows.len() >= LIMIT {
            return Err("Remove a watch first. The limit is 16.");
        }
        Ok(())
    }

    pub fn apply(&mut self, draft: &Draft) -> Result<(), &'static str> {
        self.validate(draft)?;
        let expression = draft.text.trim().to_owned();
        if let Some(id) = draft.id {
            let row = self.rows.iter_mut().find(|row| row.id == id).ok_or("Watch removed.")?;
            row.expression = expression;
            row.status = Status::Queued;
        } else {
            self.serial += 1;
            self.rows.push(Row { id: self.serial, expression, status: Status::Queued });
        }
        Ok(())
    }

    pub fn remove(&mut self, id: u64) {
        self.rows.retain(|row| row.id != id);
        if self.draft.as_ref().is_some_and(|draft| draft.id == Some(id)) {
            self.draft = None;
        }
    }

    pub fn refresh(&mut self, id: u64) {
        if let Some(row) = self.rows.iter_mut().find(|row| row.id == id) {
            if !matches!(row.status, Status::Evaluating(_)) {
                row.status = Status::Queued;
            }
        }
    }

    pub(super) fn invalidate(&mut self) {
        for row in &mut self.rows {
            row.status = Status::Idle;
        }
    }

    fn frame_changed(&mut self) {
        for row in &mut self.rows {
            row.status = Status::Queued;
        }
    }

    // The row alone owns the ticket. Removing it, editing the expression,
    // resuming, or selecting another frame invalidates queued and late work.
    fn next(&mut self) -> Option<(String, Weak<()>)> {
        if self.rows.iter().any(|row| matches!(row.status, Status::Evaluating(_))) {
            return None;
        }
        let row = self.rows.iter_mut().find(|row| matches!(row.status, Status::Queued))?;
        let ticket = Arc::new(());
        let request = Arc::downgrade(&ticket);
        row.status = Status::Evaluating(ticket);
        Some((row.expression.clone(), request))
    }

    pub(super) fn receive(&mut self, ticket: &Weak<()>, result: Result<DapEvaluateResult, String>) {
        let Some(row) = self.rows.iter_mut().find(|row| {
            matches!(&row.status, Status::Evaluating(active) if ticket.ptr_eq(&Arc::downgrade(active)))
        }) else {
            return;
        };
        row.status = match result {
            Ok(value) => {
                let text = bounded(&value.result);
                Status::Value(match value.kind.filter(|kind| !kind.is_empty()) {
                    Some(kind) => format!("{text}  ({})", bounded(&kind)),
                    None => text,
                })
            }
            Err(message) => Status::Error(bounded(&message)),
        };
    }
}

impl VsrAppState {
    pub(crate) fn debug_paused(&self) -> bool {
        self.debug.dap_state == Some(DapState::Stopped)
            && !self.debug.resume_pending
            && self.debug.revision == self.dap_host.revision()
    }

    pub(crate) fn select_debug_thread(&mut self, id: i64) {
        if !self.debug_paused()
            || self.debug.selected_thread == Some(id)
            || !self.debug.threads.iter().any(|thread| thread.id == id)
        {
            return;
        }
        self.debug.selected_thread = Some(id);
        self.debug.clear_frames();
        self.dap_host.request_stack_trace(id);
    }

    pub(crate) fn select_debug_frame(&mut self, id: i64) {
        if !self.debug_paused()
            || self.debug.selected_frame == Some(id)
            || !self.debug.stack_frames.iter().any(|frame| frame.id == id)
        {
            return;
        }
        self.debug.selected_frame = Some(id);
        self.debug.scopes.clear();
        self.debug.variables.clear();
        self.debug.expanded_vars.clear();
        self.debug.watches.frame_changed();
        self.dap_host.request_scopes(id);
    }

    /// Call only after draining queued lifecycle events. A repaint or another
    /// reply for the same frame must never repeat a side effect.
    pub(super) fn dispatch_watch(&mut self) {
        if !self.dap_host.has_session() || !self.debug_paused() {
            return;
        }
        let Some(frame) = self.debug.selected_frame else { return };
        if let Some((expression, ticket)) = self.debug.watches.next() {
            self.dap_host.evaluate_watch(expression, frame, self.debug.revision, ticket);
        }
    }
}
