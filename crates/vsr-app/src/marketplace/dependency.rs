//! One return link from a dependency or optional pack member to its source.
//! A lookup is bound to the displayed, validated chain. Only the exact
//! publisher.name is used to construct the registry request.
use super::{available, registry_revision, search, Browser, Item, Outcome};
use crate::install::{
    self,
    dependencies::{Declarations, Entry, Report, Status},
};
use crate::state::{Overlay, VsrAppState};
use anyhow::{ensure, Context, Result};
use egui::{Button, Id, Ui};
use std::sync::{Arc, Weak};
use vsr_core::{AppPaths, NotificationLevel};
use vsr_lsp::{ExtensionSource, InstalledExtension};

#[cfg(test)]
mod tests;

const CHANGED: &str =
    "The extension or its dependencies changed. Refresh Extensions and try again.";
const BACK: &str = "extension-link-back";
const SELECTED: &str = "selected_extension_source";

pub(crate) struct Link {
    source: InstalledExtension,
    parents: Vec<InstalledExtension>,
    target: String,
    pub(super) paths: AppPaths,
    session: Weak<()>,
    revision: u64,
    filter: Id,
    remote: bool,
}

impl Link {
    pub(crate) fn capture(
        state: &VsrAppState,
        ctx: &egui::Context,
        source: &InstalledExtension,
        report: &Report,
        entry: &Entry,
        pack: bool,
    ) -> Result<Self> {
        ensure!(install::valid_id(&entry.id) && install::valid_id(&source.id), CHANGED);
        let remote = matches!(entry.status, Status::Missing | Status::External);
        let mut parents = Vec::new();
        let mut current = entry;
        // Walk only the links that led to this missing package. Cyclic and
        // ambiguous rows may be inspected locally, never used for a request.
        if remote {
            ensure!(state.extensions.local(&entry.id).is_none(), CHANGED);
            while let Some(via) = &current.via {
                ensure!(parents.len() < report.required.len(), CHANGED);
                let parent = state.extensions.local(via).context(CHANGED)?;
                ensure!(
                    state.extensions.is_enabled(parent)
                        && install::managed(&state.paths.data_dir, parent),
                    CHANGED
                );
                ensure!(
                    Declarations::read(&parent.manifest)?.required.contains(&current.id),
                    CHANGED
                );
                current = report
                    .required
                    .iter()
                    .find(|r| r.id.eq_ignore_ascii_case(via) && r.status.available())
                    .context(CHANGED)?;
                parents.push(parent.clone());
            }
            let refs = Declarations::read(&source.manifest)?;
            let links = if pack { &refs.pack } else { &refs.required };
            ensure!(links.contains(&current.id), CHANGED);
        }
        Ok(Self {
            source: source.clone(),
            target: entry.id.clone(),
            parents,
            paths: state.paths.clone(),
            session: state.git.session(),
            revision: registry_revision(ctx),
            filter: Id::new(&state.extensions_query),
            remote,
        })
    }

    fn same_window(&self, state: &VsrAppState) -> bool {
        state.paths == self.paths && state.git.valid(&self.session)
    }

    fn source_current(&self, state: &VsrAppState) -> bool {
        let mut found = state.extensions.extensions().iter().filter(|e| {
            e.source == self.source.source && e.id.eq_ignore_ascii_case(&self.source.id)
        });
        found.next() == Some(&self.source) && found.next().is_none()
    }

    pub(super) fn selected(&self, state: &VsrAppState, ctx: &egui::Context) -> bool {
        self.same_window(state)
            && self.filter == Id::new(&state.extensions_query)
            && self.revision == registry_revision(ctx)
            && state.extensions_selected_id.as_ref() == Some(&self.source.id)
            && ctx.data(|d| d.get_temp::<ExtensionSource>(Id::new(SELECTED)))
                == Some(self.source.source)
    }

    pub(super) fn current(&self, state: &VsrAppState, ctx: &egui::Context) -> bool {
        self.selected(state, ctx)
            && state.extensions.local(&self.target).is_none()
            && self.source_current(state)
            && self.parents.iter().all(|ext| {
                state.extensions.local(&ext.id) == Some(ext) && state.extensions.is_enabled(ext)
            })
    }

    pub(super) fn verify(&self) -> Result<()> {
        for ext in std::iter::once(&self.source).chain(&self.parents) {
            ensure!(
                install::read_manifest(&ext.path).as_ref().ok() == Some(&ext.manifest),
                CHANGED
            );
            if ext.source == ExtensionSource::VsRustium {
                let marker = ext.path.join(vsr_lsp::extensions::DISABLED_MARKER);
                ensure!(marker.try_exists()? != ext.enabled, CHANGED);
            }
        }
        // Another window may already have installed a differently cased copy.
        let entries = match std::fs::read_dir(self.paths.extensions_dir()) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        for (i, entry) in entries.enumerate() {
            ensure!(i < 4096, "Too many local extension folders to check.");
            ensure!(
                !entry?.file_name().to_str().is_some_and(|s| s.eq_ignore_ascii_case(&self.target)),
                CHANGED
            );
        }
        Ok(())
    }

    fn fetch(&self, lookup: impl FnOnce(&str) -> Result<Vec<Item>>) -> Result<Vec<Item>> {
        self.verify()?;
        let entries = lookup(&format!("@id:{}", self.target))?;
        self.verify()?;
        ensure!(
            matches!(entries.as_slice(), [item] if item.id.eq_ignore_ascii_case(&self.target)),
            CHANGED
        );
        Ok(entries)
    }

    pub(crate) fn open(self, state: &mut VsrAppState, ctx: &egui::Context) -> Result<()> {
        if self.remote {
            ensure!(self.current(state, ctx), CHANGED);
            let Some(mut browser) = available(state, ctx) else { return Ok(()) };
            browser.lookup_dependency(Arc::new(self));
            browser.store(ctx);
            crate::actions::open_overlay(state, Overlay::Marketplace);
        } else {
            let ext = state.extensions.local(&self.target).context(CHANGED)?;
            let id = ext.id.clone();
            Arc::new(self).remember(ctx);
            select(state, ctx, id, ExtensionSource::VsRustium);
        }
        ctx.request_repaint();
        Ok(())
    }

    pub(super) fn remember(self: Arc<Self>, ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp(Id::new(BACK), Some(self)));
    }
}

fn select(state: &mut VsrAppState, ctx: &egui::Context, id: String, source: ExtensionSource) {
    state.extensions_query = format!("@id:{id}");
    state.extensions_selected_id = Some(id);
    ctx.data_mut(|d| {
        d.insert_temp(Id::new("jump_to_extension"), true);
        d.insert_temp(Id::new(SELECTED), source);
    });
}

pub(crate) fn back(state: &mut VsrAppState, ui: &mut Ui) {
    let Some(link) = ui.data_mut(|d| d.remove_temp::<Option<Arc<Link>>>(Id::new(BACK))).flatten()
    else {
        return;
    };
    let active =
        state.extensions_selected_id.as_ref().is_some_and(|s| s.eq_ignore_ascii_case(&link.target));
    let removed =
        state.extensions_selected_id.is_none() && state.extensions.local(&link.target).is_none();
    if !link.same_window(state)
        || !(active || removed)
        || !(state.extensions_query.is_empty()
            || state.extensions_query.eq_ignore_ascii_case(&format!("@id:{}", link.target)))
    {
        return;
    }
    let source = &link.source;
    if ui
        .add_enabled(!super::busy(ui.ctx()), Button::new(format!("Back to {}", source.id)).wrap())
        .on_hover_text("Return to the extension that listed this package")
        .clicked()
    {
        if link.source_current(state)
            && install::read_manifest(&source.path).as_ref().ok() == Some(&source.manifest)
        {
            select(state, ui.ctx(), source.id.clone(), source.source);
        } else {
            state.toast(NotificationLevel::Warning, CHANGED);
        }
    } else {
        link.remember(ui.ctx());
    }
}

impl Browser {
    fn lookup_dependency(&mut self, link: Arc<Link>) {
        self.query = format!("@id:{}", link.target);
        self.entries.clear();
        self.dependency = Some(link.clone());
        self.start("Checking Open VSX…", move || link.fetch(search).map(Outcome::Found));
    }

    pub(super) fn clear_dependency(&mut self) {
        if self.dependency.take().is_some() {
            self.entries.clear();
            self.review = None;
            self.versions = None;
        }
    }

    pub(super) fn discard_stale(&mut self, state: &VsrAppState, ctx: &egui::Context) -> bool {
        if self.dependency.as_ref().is_some_and(|link| !link.current(state, ctx)) {
            self.clear_dependency();
            self.query.clear();
            self.error(CHANGED);
            return true;
        }
        false
    }
}
