//! Views belong to the approved Process, never to a global extension ID.
//! A registry update invalidates both visible rows and any action under review.
mod actions;
pub(crate) mod activation;
#[cfg(test)]
mod tests;
mod view;
pub(crate) use view::show;

use super::{adapters, on_command, EditTarget, Pending, Reply, VsrAppState};
use anyhow::{ensure, Context as _, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use vsr_core::NotificationLevel;

#[derive(Default, Deserialize)]
pub(super) struct Catalog {
    version: u64,
    items: Vec<Provider>,
}

#[derive(Deserialize)]
struct Provider {
    id: String,
    title: String,
    serial: u64,
    revision: u64,
}

#[derive(Deserialize)]
pub(super) struct Page {
    serial: u64,
    revision: u64,
    generation: u64,
    #[serde(default)]
    selectable: bool,
    selection: Option<usize>,
    rows: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    label: String,
    description: String,
    tooltip: String,
    depth: usize,
    state: u8,
    command: Option<Command>,
    #[serde(default)]
    unavailable: bool,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
struct Command {
    id: String,
    title: String,
    count: u8,
}

pub(super) struct Request {
    serial: u64,
    revision: u64,
}

fn valid(s: &str, limit: usize) -> bool {
    s.len() <= limit
        && !s.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

impl Page {
    fn validate(&self, request: &Request) -> Result<()> {
        ensure!(
            self.serial == request.serial
                && self.revision == request.revision
                && self.generation != 0,
            "Tree snapshot changed. Refresh the view."
        );
        ensure!(self.rows.len() <= 1024, "Tree exceeds 1024 rows");
        ensure!(
            self.selection.is_none_or(|i| self.selectable && i < self.rows.len()),
            "Invalid tree selection"
        );
        let mut allowed = 0;
        let mut bytes = 0;
        for item in &self.rows {
            ensure!(
                item.depth <= allowed && item.depth < 12 && item.state <= 2,
                "Invalid tree nesting"
            );
            allowed = item.depth + usize::from(item.state == 2);
            ensure!(
                !item.label.trim().is_empty()
                    && valid(&item.label, 1024)
                    && valid(&item.description, 1024)
                    && valid(&item.tooltip, 4096),
                "Invalid tree item text"
            );
            bytes += item.label.len() + item.description.len() + item.tooltip.len();
            if let Some(cmd) = &item.command {
                ensure!(
                    !item.unavailable
                        && on_command::valid(&cmd.id)
                        && cmd.count <= 16
                        && !cmd.title.trim().is_empty()
                        && valid(&cmd.title, 1024),
                    "Invalid tree command"
                );
                bytes += cmd.id.len() + cmd.title.len();
            }
            ensure!(bytes <= 1024 * 1024, "Tree exceeds 1 MiB");
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Views {
    pub(super) opening: Option<Box<activation::View>>,
    catalog: Catalog,
    selected: Option<u64>,
    page: Option<Page>,
    review: Option<actions::Review>,
    error: Option<String>,
    due: Option<Instant>,
    last_read: Option<Instant>,
    interrupted: u8,
}

impl Views {
    pub fn count(&self) -> usize {
        self.catalog.items.len()
    }

    fn current(&self) -> Option<&Provider> {
        self.catalog.items.iter().find(|p| Some(p.serial) == self.selected)
    }

    pub(super) fn cancel_review(&mut self) {
        self.review = None;
    }

    fn select(&mut self, serial: Option<u64>) {
        self.selected = serial;
        self.page = None;
        self.review = None;
        self.error = None;
        self.due = serial.map(|_| Instant::now());
        self.last_read = None;
        self.interrupted = 0;
    }

    /// Called only on an explicit click on the activity icon or menu item.
    pub fn open_sole(&mut self) {
        if self.selected.is_none() && self.count() == 1 {
            self.select(Some(self.catalog.items[0].serial));
        }
    }

    pub(super) fn update(&mut self, catalog: Catalog) -> Result<()> {
        // A coalesced notification can overtake the preceding command reply.
        if catalog.version <= self.catalog.version {
            return Ok(());
        }
        ensure!(catalog.items.len() <= 12, "Too many extension views");
        for (index, entry) in catalog.items.iter().enumerate() {
            // A disposed serial cannot reappear, even under the same public view ID.
            let previous = self.catalog.items.iter().find(|p| p.serial == entry.serial);
            let consistent = match previous {
                Some(old) => {
                    old.id == entry.id && old.title == entry.title && entry.revision >= old.revision
                }
                None => entry.serial > self.catalog.version,
            };
            ensure!(
                consistent
                    && on_command::valid(&entry.id)
                    && !entry.title.trim().is_empty()
                    && valid(&entry.title, 1024)
                    && entry.serial > 0
                    && entry.serial <= entry.revision
                    && entry.revision <= catalog.version
                    && !catalog.items[..index]
                        .iter()
                        .any(|p| p.id == entry.id || p.serial == entry.serial),
                "Invalid extension view registration"
            );
        }
        let before = self.current().map(|p| p.revision);
        self.catalog = catalog;
        if self.selected.is_some() {
            if let Some(current) = self.current() {
                if before != Some(current.revision) {
                    self.review = None;
                    self.page = None;
                    if self.interrupted < 3 {
                        self.error = None;
                        // Cap the refresh rate, without postponing forever during a burst.
                        let deadline = Instant::now() + Duration::from_millis(120);
                        let deadline = self
                            .last_read
                            .map_or(deadline, |t| deadline.max(t + Duration::from_millis(350)));
                        self.due.get_or_insert(deadline);
                    }
                }
            } else {
                self.select(None);
            }
        }
        Ok(())
    }
}

pub(super) fn visible(state: &VsrAppState) -> bool {
    state.sidebar_visible
        && state.active_view == crate::state::ActivityView::ExtensionViews
        && state.overlay == crate::state::Overlay::None
        && !state.should_quit
}

fn check(state: &VsrAppState) -> Result<()> {
    ensure!(visible(state), "Reopen the Extension Views panel.");
    ensure!(!adapters::busy(state), "The extension host is busy.");
    ensure!(
        state.host.process.is_some()
            && state.host.workspace.as_ref().is_some_and(|w| w.matches(state)),
        "Extension or workspace changed. Reopen this view."
    );
    Ok(())
}

enum RowAction {
    Select(usize),
    Toggle(usize),
}

/// A tree read intentionally carries neither editor content nor edit authority.
fn read(state: &mut VsrAppState, action: Option<RowAction>) -> Result<()> {
    check(state)?;
    let views = &state.host.trees;
    let provider = views.current().context("Choose a view first.")?;
    let request = Request { serial: provider.serial, revision: provider.revision };
    let mut data = json!({"id":provider.id, "serial":provider.serial, "revision":provider.revision,
        "action":"refresh"});
    if let Some(action) = action {
        let page = views.page.as_ref().context("Tree changed")?;
        let (operation, index) = match action {
            RowAction::Toggle(index) => {
                ensure!(
                    page.rows.get(index).is_some_and(|r| r.state != 0),
                    "Expected a tree branch"
                );
                ("toggle", index)
            }
            RowAction::Select(index) => {
                ensure!(page.selectable && index < page.rows.len(), "Invalid tree selection");
                ("select", index)
            }
        };
        data["action"] = Value::String(operation.into());
        data["generation"] = json!(page.generation);
        data["index"] = json!(index);
    }
    let mut payload = json!({"tree":data});
    super::workspace_payload(state, &mut payload)?;
    ensure!(
        serde_json::to_vec(&payload)?.len() <= 1024 * 1024,
        "Workspace exceeds the view request limit"
    );
    state.host.send(
        payload,
        Pending {
            started: Instant::now(),
            activation: false,
            after_activation: None,
            target: None,
            test: None,
            tree: Some(request),
        },
    )?;
    state.host.trees.error = None;
    state.host.trees.due = None;
    state.host.trees.last_read = Some(Instant::now());
    state.request_repaint();
    Ok(())
}

pub(super) fn finish(state: &mut VsrAppState, request: Request, reply: Reply) {
    state.host.commands = reply.commands;
    let views = &mut state.host.trees;
    let Some(current) = views.current().filter(|p| p.serial == request.serial) else { return };
    if current.revision != request.revision {
        views.interrupted = views.interrupted.saturating_add(1);
        if views.interrupted >= 3 {
            views.due = None;
            views.error = Some("The provider keeps changing. Refresh manually.".into());
        }
        return;
    }
    let result = (|| -> Result<Page> {
        if let Some(error) = reply.error {
            anyhow::bail!("{}", error.chars().take(1024).collect::<String>());
        }
        ensure!(reply.edited.is_none() && reply.tests.is_none(), "Unexpected tree response");
        let page = reply.tree.context("Missing tree response")?;
        page.validate(&request)?;
        ensure!(
            views.page.as_ref().is_none_or(|old| page.generation > old.generation),
            "Expired tree page"
        );
        Ok(page)
    })();
    views.interrupted = 0;
    match result {
        Ok(page) => views.page = Some(page),
        Err(error) => {
            views.page = None;
            views.error = Some(error.to_string());
        }
    }
    for message in reply.messages.into_iter().take(8) {
        state.toast(NotificationLevel::Info, message);
    }
}
