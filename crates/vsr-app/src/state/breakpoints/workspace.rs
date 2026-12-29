use super::{
    catalog::{Catalog, Entry},
    storage::Scope,
    Breakpoint, Breakpoints, EditorDocument, TabContent, VsrAppState,
};
use std::path::{Path, PathBuf};
use vsr_core::NotificationLevel;

const READ_BUDGET: u64 = 64 * 1024 * 1024;

impl VsrAppState {
    pub(crate) fn has_breakpoint_editor(&self, path: &Path) -> bool {
        self.tabs.iter().any(|tab| matches!(&tab.content, TabContent::Editor(doc) if doc.path.as_deref() == Some(path)))
    }

    pub(crate) fn checkpoint_breakpoints(&mut self, keep_drafts: bool) {
        let catalog = &mut self.debug.breakpoints.catalog;
        if catalog.scope.is_none() {
            return;
        }
        for tab in &self.tabs {
            let TabContent::Editor(doc) = &tab.content else { continue };
            if let Some(snapshot) = doc.path.as_ref().and_then(|p| self.file_snapshots.get(p)) {
                catalog.observe(doc, *snapshot, keep_drafts);
            }
        }
        catalog.flush();
    }

    pub(crate) fn recover_breakpoints(&mut self, disk: Breakpoints) {
        if let Some(TabContent::Editor(doc)) = self
            .tabs
            .iter_mut()
            .find(|tab| Some(tab.id) == self.active_tab)
            .map(|tab| &mut tab.content)
        {
            self.debug.breakpoints.catalog.recover(doc, disk);
        }
    }

    pub(crate) fn close_breakpoint_editor(&mut self, doc: &EditorDocument) {
        let Some(path) = &doc.path else { return };
        let catalog = &mut self.debug.breakpoints.catalog;
        if let Some(snapshot) = self.file_snapshots.get(path) {
            catalog.observe(doc, *snapshot, false);
            catalog.flush();
        }
        if let Some(entry) = catalog.files.get_mut(path) {
            entry.closed();
        }
        if self.dap_host.has_session() {
            let mut budget = READ_BUDGET;
            catalog.validate(path, &mut budget);
            self.sync_all_breakpoints();
        }
    }

    pub(crate) fn switch_breakpoint_workspace(&mut self, editing_workspace: bool) {
        let captured = Scope::capture(self);
        if let Ok(Some(scope)) = &captured {
            if self.debug.breakpoints.catalog.scope.as_ref() == Some(scope)
                && self.debug.breakpoints.catalog.warning.is_none()
            {
                return;
            }
        }
        self.checkpoint_breakpoints(self.hot_exit_enabled);
        let state = &mut self.debug.breakpoints;
        // Clearing old requests is safe. Sending the new project's markers
        // to an already running adapter would cross a workspace boundary.
        state.detached = self.dap_host.has_session();
        if state.detached {
            let paths = state
                .sent
                .keys()
                .chain(state.failed.keys())
                .chain(state.pending.keys())
                .collect::<std::collections::BTreeSet<_>>();
            for path in paths {
                self.dap_host.set_breakpoints_spec(path, &[]);
            }
        }
        state.sent.clear();
        state.deactivated = false;
        state.pending.clear();
        state.failed.clear();
        state.issues.clear();
        state.draft = None;
        let previous = std::mem::take(&mut state.catalog);
        match captured {
            Ok(Some(scope)) => state.catalog = Catalog::load(scope),
            Ok(None) => {}
            Err(_) => state.catalog.warning = Some(
                "Breakpoint storage is unavailable. Keep the user profile outside project folders.",
            ),
        }
        let catalog = &mut state.catalog;
        // Only an explicit Add/Remove Folder or Save Workspace can carry
        // markers forward. Opening another workspace always loads its own set.
        let mut inherited = std::collections::BTreeSet::new();
        if editing_workspace && catalog.warning.is_none() && previous.warning.is_none() {
            if let Some(scope) = &catalog.scope {
                for (path, mut entry) in previous.files {
                    if !scope.contains(&path) {
                        continue;
                    }
                    if let std::collections::btree_map::Entry::Vacant(slot) =
                        catalog.files.entry(path)
                    {
                        entry.require_review();
                        inherited.insert(slot.key().clone());
                        slot.insert(entry);
                        catalog.dirty = true;
                    }
                }
            }
        }
        for tab in &mut self.tabs {
            let TabContent::Editor(doc) = &mut tab.content else { continue };
            if doc.path.as_ref().is_none_or(|path| inherited.contains(path)) {
                doc.breakpoints.require_review();
                doc.history.review_hidden_breakpoints();
                continue;
            }
            doc.clear_breakpoints();
            if let Some(snapshot) = doc.path.as_ref().and_then(|p| self.file_snapshots.get(p)) {
                catalog.attach(doc, *snapshot);
            }
        }
        catalog.flush();
    }

    pub(crate) fn rename_breakpoints(&mut self, from: &Path, to: &Path) {
        let catalog = &mut self.debug.breakpoints.catalog;
        for (path, mut entry) in std::mem::take(&mut catalog.files) {
            if let Some(new) = super::super::rename::remap(&path, from, to) {
                if catalog.scope.as_ref().is_some_and(|s| s.contains(&new)) {
                    if vsr_core::LanguageId::from_path(&path)
                        != vsr_core::LanguageId::from_path(&new)
                    {
                        entry.require_review();
                    }
                    catalog.files.insert(new, entry);
                }
                catalog.dirty = true;
            } else if path.starts_with(to) {
                catalog.dirty = true;
            } else {
                catalog.files.insert(path, entry);
            }
        }
        self.checkpoint_breakpoints(self.hot_exit_enabled);
        self.refresh_breakpoint_sources(&[to.to_owned()]);
    }

    pub(super) fn verify_breakpoint_sources(&mut self, paths: &[PathBuf]) {
        let catalog = &mut self.debug.breakpoints.catalog;
        let changed: Vec<_> = catalog
            .files
            .keys()
            .filter(|path| paths.is_empty() || paths.iter().any(|p| path.starts_with(p)))
            .cloned()
            .collect();
        let mut budget = READ_BUDGET;
        for path in changed {
            catalog.validate(&path, &mut budget);
        }
        // Standalone editors may not be in a workspace catalog. Do not
        // reactivate expressions against a replaced or unverifiable source.
        if paths.is_empty() {
            for tab in &mut self.tabs {
                let TabContent::Editor(doc) = &mut tab.content else { continue };
                let Some(path) = &doc.path else { continue };
                if catalog.files.contains_key(path)
                    || !doc.breakpoints.entries().any(|(_, point)| {
                        matches!(point, Breakpoint::Condition(_) | Breakpoint::Log(_))
                    })
                {
                    continue;
                }
                let valid = self.file_snapshots.get(path).is_some_and(|snapshot| {
                    Entry::loaded(*snapshot, Breakpoints::default())
                        .check_source(path, &mut budget)
                        .is_some()
                });
                if !valid {
                    doc.breakpoints.require_review();
                    doc.history.review_hidden_breakpoints();
                }
            }
        }
    }

    pub(crate) fn refresh_breakpoint_sources(&mut self, paths: &[PathBuf]) {
        if self.dap_host.has_session() && !self.debug.breakpoints.detached {
            self.verify_breakpoint_sources(paths);
            self.sync_all_breakpoints();
        }
    }

    pub(crate) fn open_saved_breakpoint(&mut self, path: &Path, line: usize) -> Option<usize> {
        let mut budget = READ_BUDGET;
        if !self.debug.breakpoints.catalog.validate(path, &mut budget)
            || self.has_breakpoint_editor(path)
        {
            self.toast(
                NotificationLevel::Warning,
                "Source changed or unavailable. Remove the saved breakpoint and set it again.",
            );
            self.sync_all_breakpoints();
            return None;
        }
        let id = self.open_file(path)?;
        self.tabs.iter().position(|tab| tab.id == id && matches!(&tab.content,
            TabContent::Editor(doc) if doc.path.as_deref() == Some(path) && doc.breakpoints.contains(&line)))
    }

    pub(crate) fn remove_saved_breakpoint(&mut self, path: &Path, line: usize) {
        let catalog = &mut self.debug.breakpoints.catalog;
        let Some(entry) = catalog.files.get_mut(path) else { return };
        if !entry.points.remove(&line) {
            return;
        }
        entry.recovery = None;
        if entry.points.is_empty() {
            catalog.forget(path);
        }
        catalog.dirty = true;
        self.sync_breakpoints_for_file(path);
    }

    pub(crate) fn clear_all_breakpoints(&mut self) {
        for tab in &mut self.tabs {
            if let TabContent::Editor(doc) = &mut tab.content {
                doc.clear_breakpoints();
            }
        }
        let catalog = &mut self.debug.breakpoints.catalog;
        catalog.dirty |= !catalog.files.is_empty();
        catalog.files.clear();
        catalog.flush();
        self.debug.breakpoints.draft = None;
        self.sync_all_breakpoints();
    }
}
