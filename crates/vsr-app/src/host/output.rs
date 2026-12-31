//! Text channels are private to the active host. The process sends operations,
//! never a replacement snapshot that could bring back user-cleared messages.
use super::{picker, Host, Pending, VsrAppState};
use crate::{state::PanelTab, ui::review};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;

#[cfg(test)]
mod tests;

const BYTES: usize = 64 * 1024;
const CHANNELS: usize = 8;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Operation {
    Create { id: u32, name: String },
    Write { id: u32, text: String, replace: bool },
    Show { id: u32, preserve: bool },
    Hide { id: u32 },
    Dispose { id: u32 },
}

pub(super) fn validate(batch: &[Operation]) -> Result<()> {
    ensure!(batch.len() <= 128, "Too many output operations");
    let mut bytes = 0;
    for action in batch {
        match action {
            Operation::Create { name, .. } => {
                ensure!(!name.trim().is_empty() && name.len() <= 96, "Invalid output channel name");
            }
            Operation::Write { text, .. } => {
                bytes += text.len();
                ensure!(bytes <= BYTES, "Extension output exceeds 64 KiB");
            }
            _ => {}
        }
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct Channels {
    entries: Vec<Channel>,
    last_id: u32,
    current: Option<u32>,
    // A confirmed tree item invokes a command without a command picker.
    // Set only from the outbound request, never from a provider's response.
    pub(super) tree_command: bool,
    pub(crate) focus: bool,
}

#[derive(Default)]
pub(crate) struct Channel {
    pub(crate) id: u32,
    pub(crate) label: String,
    pub(crate) clipped: bool,
    pub(crate) lines: Vec<String>,
    raw: String,
    dirty: bool,
}

impl Channel {
    fn clear(&mut self) {
        self.raw.clear();
        self.lines.clear();
        self.clipped = false;
    }

    fn refresh(&mut self) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let bytes = self.raw.len().saturating_sub(BYTES);
        // A final append without a newline still consumes a displayed row.
        let breaks = if self.raw.ends_with('\n') { 2048 } else { 2047 };
        let lines = self.raw.rmatch_indices('\n').nth(breaks).map_or(0, |(at, _)| at + 1);
        let skip = self.raw.ceil_char_boundary(bytes.max(lines));
        if skip != 0 {
            self.raw.drain(..skip);
            self.clipped = true;
        }
        self.lines = self.raw.lines().map(|line| review::code(line).into_owned()).collect();
    }
}

enum Reveal {
    Show(bool),
    Hide,
}

impl Channels {
    pub(crate) fn entries(&self) -> &[Channel] {
        &self.entries
    }

    pub(crate) fn selected(&self) -> Option<&Channel> {
        self.entries.iter().find(|c| Some(c.id) == self.current)
    }

    pub(crate) fn select(&mut self, id: Option<u32>) {
        self.current = id;
        self.focus = false;
    }

    fn index(&self, id: u32) -> Result<usize> {
        self.entries.iter().position(|c| c.id == id).context("Unknown output channel")
    }

    // The caller drops this host on any protocol error. Defer all panel
    // changes until the whole batch has passed the identity checks.
    fn apply(&mut self, batch: Vec<Operation>, allow_reveal: bool) -> Result<Option<Reveal>> {
        let mut original = self.current;
        let mut reveal = None;
        for action in batch {
            match action {
                Operation::Create { id, name } => {
                    ensure!(
                        self.entries.len() < CHANNELS && id > self.last_id,
                        "Invalid output channel"
                    );
                    self.last_id = id;
                    self.entries.push(Channel {
                        id,
                        label: format!("Extension #{id} · {}", review::text(&name)),
                        ..Channel::default()
                    });
                }
                Operation::Write { id, text, replace } => {
                    let i = self.index(id)?;
                    let channel = &mut self.entries[i];
                    if replace {
                        channel.clear();
                    }
                    channel.raw.push_str(&text);
                    channel.dirty = true;
                }
                Operation::Show { id, preserve } => {
                    self.index(id)?;
                    if allow_reveal {
                        self.current = Some(id);
                        reveal = Some(Reveal::Show(preserve));
                    }
                }
                Operation::Hide { id } => {
                    self.index(id)?;
                    if !allow_reveal || self.current != Some(id) {
                        continue;
                    }
                    if original == Some(id) {
                        self.select(None);
                        reveal = Some(Reveal::Hide);
                    } else {
                        self.select(original);
                        reveal = None;
                    }
                }
                Operation::Dispose { id } => {
                    let i = self.index(id)?;
                    self.entries.remove(i);
                    if original == Some(id) {
                        original = None;
                    }
                    if self.current == Some(id) {
                        self.select(original);
                        reveal = None;
                    }
                }
            }
        }
        for channel in &mut self.entries {
            channel.refresh();
        }
        Ok(reveal)
    }
}

impl Host {
    pub(crate) fn output_source(&self) -> String {
        if let Some(id) = &self.owner {
            format!("Installed · {}", review::text(id))
        } else if let Some(path) = &self.source {
            format!("Local · {}", super::review_path(path))
        } else {
            "Local extension".to_string()
        }
    }
}

pub(crate) fn clear(state: &mut VsrAppState) {
    let output = &mut state.host.output;
    if let Some(id) = output.current {
        if let Some(channel) = output.entries.iter_mut().find(|c| c.id == id) {
            channel.clear();
        }
    } else {
        state.log_buffer.clear();
    }
}

pub(super) fn receive(
    state: &mut VsrAppState,
    ctx: &egui::Context,
    pending: &Pending,
    command: Option<&picker::Command>,
    batch: Vec<Operation>,
) -> Result<()> {
    ensure!(
        state.host.test_folder.is_none()
            && (pending.activation
                || state.host.output.tree_command
                || command.is_some_and(|p| !p.cancelled))
            && pending.test.is_none()
            && pending.tree.is_none(),
        "Unexpected output channel response"
    );
    let reveal = pending.target.as_ref().is_none_or(|target| target.matches(state))
        && state.terminal_find.is_none()
        && !crate::app::modal_input_active(state, ctx);
    match state.host.output.apply(batch, reveal)? {
        Some(Reveal::Show(preserve)) => {
            state.panel_visible = true;
            state.active_panel_tab = PanelTab::Output;
            state.terminal_focused = false;
            state.debug_console_focused = false;
            state.debug_console_repl_id = None;
            state.host.output.focus = !preserve && !crate::app::editing_text_field(ctx);
        }
        Some(Reveal::Hide) if state.panel_visible && state.active_panel_tab == PanelTab::Output => {
            state.hide_panel();
        }
        _ => {}
    }
    Ok(())
}
