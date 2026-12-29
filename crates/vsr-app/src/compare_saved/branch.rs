//! Branch selection and comparison share the saved-file dialog and its
//! autosave guard. A fresh channel per request prevents late replies from
//! taking over a different document, repository or comparison.
mod source;
#[cfg(test)]
mod tests;
pub(crate) mod timeline;

use super::{Loaded, Phase, WORKERS};
use crate::state::VsrAppState;
use anyhow::{Context as _, Result};
use egui::{Context, Key, Modifiers, ScrollArea, Ui};
use source::{Branch, Choice, Inventory};
use std::borrow::Cow;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::{oneshot, Mutex};

#[derive(Clone)]
pub(super) struct Scope {
    root: PathBuf,
    session: Weak<()>,
    mutation: Weak<Mutex<()>>,
    label: String,
    path: String,
    selected: Option<Branch>,
    pub(super) timeline: bool,
    head: Option<String>,
}

fn supported_name(name: &str) -> bool {
    !name.is_empty()
        && !name.eq_ignore_ascii_case(".git")
        && !name.contains(['\\', ':', '\u{fffd}'])
        && !name.ends_with([' ', '.'])
        && crate::ui::review::text(name) == name
}

impl Scope {
    pub fn new(state: &VsrAppState, file: &Path, timeline: bool) -> Result<Self, &'static str> {
        let (root, repo) =
            state.git.for_path(file).ok_or("Open a file in a local Git repository first.")?;
        if !timeline && state.git.current.root.as_ref() != Some(root) {
            return Err("Select this file’s repository in Source Control first.");
        }
        let relative =
            file.strip_prefix(root).map_err(|_| "File outside the selected repository.")?;
        let mut parts = Vec::new();
        for part in relative.components() {
            let Component::Normal(name) = part else { return Err("Unsupported Git path.") };
            let name = name.to_str().ok_or("Comparison requires a UTF-8 path.")?;
            if !supported_name(name) {
                return Err("Unsupported Git path.");
            }
            parts.push(name);
        }
        let path = parts.join("/");
        if path.is_empty() || path.len() > 4096 {
            return Err("Unsupported Git path.");
        }
        Ok(Self {
            root: root.clone(),
            session: state.git.session(),
            mutation: Arc::downgrade(&repo.mutation),
            label: format!("{} · {path}", repo.label),
            path,
            selected: None,
            timeline,
            head: repo.snapshot.status.head_oid.clone(),
        })
    }

    pub fn current(&self, state: &VsrAppState, file: &Path) -> bool {
        state.git.valid(&self.session)
            && (self.timeline || state.git.current.root.as_ref() == Some(&self.root))
            && state.git.for_path(file).is_some_and(|(path, repo)| {
                path == &self.root
                    && self.mutation.ptr_eq(&Arc::downgrade(&repo.mutation))
                    && (!self.timeline || self.head == repo.snapshot.status.head_oid)
            })
    }

    pub fn label(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.label)
    }

    pub fn heading(&self, ui: &mut Ui) {
        if let Some(selected) = &self.selected {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("{}  {}", &selected.oid[..12], selected.name))
                        .monospace(),
                )
                .truncate(),
            )
            .on_hover_text(format!("{}\n{}", selected.name, selected.oid));
        }
    }

    fn spawn(
        &self,
        state: &VsrAppState,
        ctx: &Context,
        work: impl Future<Output = Result<Loaded>> + Send + 'static,
    ) -> Phase {
        let Some(mutation) = self.mutation.upgrade() else {
            return Phase::Error("Repository changed.".into());
        };
        let (mut tx, rx) = oneshot::channel();
        let ctx = ctx.clone();
        state.runtime.spawn(async move {
            let inspect = async {
                let _permit = WORKERS.acquire().await?;
                let _lock =
                    mutation.try_lock().context("Wait for the current Git operation to finish.")?;
                tokio::time::timeout(Duration::from_secs(30), work)
                    .await
                    .context("Git inspection timed out.")?
            };
            tokio::select! {
                biased;
                _ = tx.closed() => (),
                result = inspect => if tx.send(result).is_ok() { ctx.request_repaint(); }
            }
        });
        Phase::Loading(rx)
    }

    pub fn list(&self, state: &VsrAppState, ctx: &Context) -> Phase {
        let root = self.root.clone();
        self.spawn(state, ctx, async move {
            let inventory = source::list(&root).await?;
            Ok(Loaded::Choices(Picker { inventory, query: String::new(), cursor: 0, focus: true }))
        })
    }

    pub fn compare(&mut self, state: &VsrAppState, ctx: &Context, choice: Choice) -> Phase {
        let Some(doc) = state.active_doc() else { return Phase::Error("Editor closed.".into()) };
        self.selected = Some(choice.branch.clone());
        let path = self.path.clone();
        let buffer = doc.buffer.clone();
        let encoding = doc.encoding;
        ctx.memory_mut(|m| m.stop_text_input());
        self.spawn(state, ctx, async move {
            source::compare(choice, path, buffer, encoding).await.map(Loaded::Comparison)
        })
    }
}

pub(super) struct Picker {
    inventory: Inventory,
    query: String,
    cursor: usize,
    focus: bool,
}

impl Picker {
    pub fn draw(&mut self, ui: &mut Ui, height: f32) -> Option<Choice> {
        let id = ui.id().with("filter-branches");
        let first = self.focus;
        if first {
            // The async reply can arrive in the same frame as the first
            // filter keystroke. Give TextEdit focus before it reads events.
            egui::text_edit::TextEditState::default().store(ui.ctx(), id);
            ui.memory_mut(|m| m.request_focus(id));
        }
        let focused = ui.is_enabled() && ui.memory(|m| m.has_focus(id));
        let pressed = |key| focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let (up, down, enter) =
            (pressed(Key::ArrowUp), pressed(Key::ArrowDown), pressed(Key::Enter));
        let response = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(id)
                .char_limit(512)
                .desired_width(ui.available_width())
                .hint_text("Filter local branches by name or commit"),
        );
        if first {
            self.focus = ui.is_sizing_pass() || !response.has_focus();
            if self.focus {
                ui.ctx().request_repaint();
            }
        }
        let query = self.query.trim().to_lowercase();
        let matches: Vec<_> = self
            .inventory
            .branches
            .iter()
            .filter(|b| {
                query.is_empty()
                    || b.name.to_lowercase().contains(&query)
                    || b.oid.starts_with(&query)
            })
            .collect();
        if first || response.changed() {
            self.cursor = 0;
        }
        if matches.is_empty() {
            ui.weak("No matching local branches");
            return None;
        }
        if up || down {
            self.cursor = (self.cursor + if down { 1 } else { matches.len() - 1 }) % matches.len();
        }
        ui.weak(format!("{} local · ↑ ↓ select · Enter to compare", matches.len()));
        // Enter from opening the command must not pick an unseen branch.
        let mut choice = (enter && !first).then_some(self.cursor);
        let row = ui.spacing().interact_size.y.max(25.);
        let available = (height - ui.min_rect().height() - 12.).max(row * 2.);
        let mut scroll = ScrollArea::vertical().id_salt("local-branches").max_height(available);
        if first || up || down || response.changed() {
            let center = (self.cursor as f32 + 0.5) * (row + ui.spacing().item_spacing.y);
            scroll = scroll.vertical_scroll_offset((center - available * 0.5).max(0.));
        }
        scroll.show_rows(ui, row, matches.len(), |ui, range| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            for index in range {
                let b = matches[index];
                let text = egui::RichText::new(format!("{}  {}", &b.oid[..12], b.name)).monospace();
                let clicked = ui
                    .push_id((&b.name, &b.oid), |ui| {
                        ui.add_sized(
                            [ui.available_width(), row],
                            egui::SelectableLabel::new(index == self.cursor, text),
                        )
                        .on_hover_text(format!("{}\n{}", b.name, b.oid))
                        .clicked()
                    })
                    .inner;
                if clicked {
                    choice = Some(index);
                }
            }
        });
        choice.map(|index| Choice {
            tree: self.inventory.tree.clone(),
            branch: matches[index].clone(),
        })
    }
}
