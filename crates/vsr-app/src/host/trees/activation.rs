//! A manifest offers a tree, never a provider or permission to run code.
use crate::host::{
    begin, node_path, on_command, review_path,
    selection::{eligible, Selection, Trigger},
    EditTarget, Scope, VsrAppState, Workspace,
};
use crate::state::{ActivityView, Overlay};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{collections::BTreeMap, fmt, path::Path};
use vsr_core::NotificationLevel;
use vsr_lsp::{ExtensionRegistry, InstalledExtension};

#[cfg(test)]
mod tests;

pub(crate) struct Offer<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub explicit: bool,
}

// An explicit event alone could refer to a built-in or another package's view.
// Only an unconditional native tree contribution supplies an activation target.
fn entries(ext: &InstalledExtension) -> impl Iterator<Item = (&str, &Value)> {
    ext.manifest
        .contributes
        .views
        .as_object()
        .into_iter()
        .flat_map(|groups| groups.iter())
        .flat_map(|(group, entries)| {
            entries.as_array().into_iter().flatten().map(move |entry| (group.as_str(), entry))
        })
}

fn unique<'a>(data: &Path, registry: &'a ExtensionRegistry) -> BTreeMap<&'a str, Option<&'a Path>> {
    let mut ids = BTreeMap::new();
    for ext in
        registry.extensions().iter().filter(|e| e.enabled && crate::install::managed(data, e))
    {
        for (_, entry) in entries(ext) {
            if let Some(id) = entry["id"].as_str().filter(|id| on_command::valid(id)) {
                ids.entry(id).and_modify(|owner| *owner = None).or_insert(Some(ext.path.as_path()));
            }
        }
    }
    ids
}

fn local(state: &VsrAppState) -> bool {
    !state.remote.is_mounted()
        && state.container_shell.is_none()
        && (Scope::target(state).is_ok()
            || (state.workspace_root.is_none()
                && state.workspace_file.is_none()
                && state.folders.is_empty()))
}

pub(crate) fn offers(state: &VsrAppState) -> BTreeMap<&Path, Vec<Offer<'_>>> {
    let mut offers = BTreeMap::new();
    if !local(state) {
        return offers;
    }
    let ids = unique(&state.paths.data_dir, &state.extensions);
    for ext in eligible(state) {
        let trees: Vec<_> = entries(ext)
            .filter_map(|(group, entry)| {
                let id = entry["id"].as_str()?;
                let name = entry["name"].as_str()?;
                if !on_command::valid(group)
                    || ids.get(id) != Some(&Some(ext.path.as_path()))
                    || id.contains(['*', ':'])
                    || id.starts_with("workbench.")
                    || id.starts_with("vscode.")
                    || entry.get("type").is_some_and(|kind| kind != "tree")
                    || entry.get("when").is_some()
                    || name.trim().is_empty()
                    || !super::valid(name, 256)
                {
                    return None;
                }
                let explicit = ext
                    .manifest
                    .extra
                    .get("activationEvents")
                    .and_then(Value::as_array)
                    .is_some_and(|events| {
                        events
                            .iter()
                            .any(|e| e.as_str().and_then(|s| s.strip_prefix("onView:")) == Some(id))
                    });
                Some(Offer { id, name, explicit })
            })
            .take(12)
            .collect();
        if !trees.is_empty() {
            offers.insert(ext.path.as_path(), trees);
        }
    }
    offers
}

pub(crate) fn activate(state: &mut VsrAppState, package: &str, id: &str) {
    let Some((ext, offer)) = state.extensions.local(package).and_then(|ext| {
        let offer = offers(state).remove(ext.path.as_path())?.into_iter().find(|o| o.id == id)?;
        Some((ext, offer))
    }) else {
        state.toast(
            NotificationLevel::Warning,
            "Tree view unavailable or ambiguous. Refresh Extensions.",
        );
        return;
    };
    let view = View {
        package: ext.id.clone(),
        id: id.into(),
        name: offer.name.into(),
        explicit: offer.explicit,
        workspace: Workspace::capture(state),
        folders: None,
        owner: state.host.owner.clone(),
        process: state.host.process.as_ref().map(|p| p.child.id()),
    };
    let selection = Selection {
        extension: ext.clone(),
        trigger: Trigger::View(Box::new(view)),
        target: EditTarget::capture(state),
    };
    begin(state, selection.extension.path.clone(), Some(selection));
}

pub(in crate::host) struct View {
    package: String,
    id: String,
    name: String,
    explicit: bool,
    workspace: Workspace,
    folders: Option<Vec<(u64, u64)>>,
    owner: Option<String>,
    process: Option<u32>,
}

impl fmt::Debug for View {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("View").field("id", &self.id).finish_non_exhaustive()
    }
}

pub(in crate::host) fn identity(path: &Path) -> Result<(u64, u64)> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_dir() && node_path(&path.canonicalize()?)? == node_path(path)?,
        "Workspace folder changed."
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, "Unexpected workspace link.");
        Ok((0, meta.creation_time()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let time = meta.created()?.duration_since(std::time::UNIX_EPOCH)?;
        Ok((time.as_secs(), u64::from(time.subsec_nanos())))
    }
}

impl View {
    // Both checks run off the UI thread, under the managed package lock.
    pub(in crate::host) fn verify(
        &mut self,
        data: &Path,
        registry: &ExtensionRegistry,
    ) -> Result<()> {
        let ext = registry.local(&self.package).context("The view extension was removed.")?;
        ensure!(
            unique(data, registry).get(self.id.as_str()) == Some(&Some(ext.path.as_path())),
            "The requested tree view is missing or ambiguous. Refresh Extensions."
        );
        let current = self
            .workspace
            .folders
            .iter()
            .chain(&self.workspace.root)
            .map(|path| identity(path))
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            self.folders.as_ref().is_none_or(|old| *old == current),
            "Workspace folder changed. Review the tree again."
        );
        self.folders = Some(current);
        Ok(())
    }

    pub(in crate::host) fn check_current(
        &self,
        state: &VsrAppState,
        ext: &InstalledExtension,
    ) -> Result<()> {
        ensure!(
            self.workspace.matches(state)
                && self.process == state.host.process.as_ref().map(|p| p.child.id())
                && self.owner == state.host.owner
                && !state.host.busy()
                && state.overlay == Overlay::None
                && !state.lsp_picker_open()
                && state.extensions.local(&self.package) == Some(ext)
                && offers(state)
                    .get(ext.path.as_path())
                    .is_some_and(|views| views.iter().any(|o| o.id == self.id)),
            "Tree view, extension or workspace changed. Review the view again."
        );
        Ok(())
    }

    pub(in crate::host) fn description(&self, editor: Option<&EditTarget>) -> String {
        let event = if self.explicit { "explicit" } else { "from contributes.views" };
        let editor = editor.map_or_else(
            || "No active text editor".into(),
            |doc| doc.path.as_deref().map_or_else(|| "Untitled".into(), review_path),
        );
        let folders =
            self.workspace.folders.iter().map(|p| review_path(p)).collect::<Vec<_>>().join("\n");
        format!("Event: onView:{} ({event})\nExtension tree: {}\nEditor: {editor}\nProfile: {}\nWorkspace folders: {}\nActivation only. The selected tree will load without running an item command.",
            self.id, self.name.escape_debug(), self.workspace.paths.profile_name().escape_debug(),
            if folders.is_empty() { "none" } else { &folders })
    }

    pub(in crate::host) fn open(self, state: &mut VsrAppState) {
        let views = &mut state.host.trees;
        let Some(serial) = views.catalog.items.iter().find(|p| p.id == self.id).map(|p| p.serial)
        else {
            state.toast(
                NotificationLevel::Warning,
                format!(
                    "{} did not register tree provider {}. No view was opened.",
                    self.package, self.id
                ),
            );
            return;
        };
        if state.active_view != ActivityView::Extensions
            || !state.sidebar_visible
            || state.overlay != Overlay::None
            || !self.workspace.matches(state)
            || !local(state)
        {
            state.toast(
                NotificationLevel::Info,
                "Activation completed. Open Extension Views to choose the tree.",
            );
            return;
        }
        state.host.trees.select(Some(serial));
        state.active_view = ActivityView::ExtensionViews;
        state.request_repaint();
    }
}
