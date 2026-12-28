//! Explicit, activation-only requests for the active local workspace editor.
//! Listing offers is a registry lookup. Disk checks run only after a click.
use super::{
    begin, node_path,
    selection::{eligible, Selection, Trigger},
    EditTarget, Scope, VsrAppState, Workspace, MAX_EDITOR_BYTES,
};
use crate::install::{read_folder, FolderIdentity};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fmt,
    path::{Component, Path, PathBuf},
};
use vsr_core::{LanguageId, NotificationLevel};
use vsr_lsp::InstalledExtension;
use vsr_workspace::{check_external_modification, ExternalChangeStatus, FileSnapshot};

pub(crate) struct Offer<'a> {
    pub language: LanguageId,
    pub file: &'a Path,
    folder: &'a Path,
    extension: &'a InstalledExtension,
    disk: FileSnapshot,
}

fn matches(events: Option<&Value>, language: LanguageId) -> bool {
    // Unknown file types fall back to plaintext. A missing ID, wildcard,
    // language alias or contributed filename must never trigger activation.
    language != LanguageId::PlainText
        && events.and_then(Value::as_array).is_some_and(|events| {
            events.iter().any(|e| {
                e.as_str().and_then(|s| s.strip_prefix("onLanguage:")) == Some(language.as_str())
            })
        })
}

pub(crate) fn offers(state: &VsrAppState) -> BTreeMap<&Path, Offer<'_>> {
    let mut offers = BTreeMap::new();
    let Some(doc) = state.active_doc() else { return offers };
    let Some(file) = doc.path.as_deref() else { return offers };
    let Some(&disk) = state.file_snapshots.get(file) else { return offers };
    if doc.language == LanguageId::PlainText
        || !file.is_absolute()
        || file.components().any(|part| matches!(part, Component::ParentDir))
        || state.remote.is_mounted()
        || Scope::target(state).is_err()
        || state.conflict_states.contains_key(file)
        || doc.buffer.len_bytes() > MAX_EDITOR_BYTES
    {
        return offers;
    }
    // Match the bridge's workspace.getWorkspaceFolder, including nested roots.
    // active_root() can fall back to an unrelated folder for an external file.
    let Some(folder) = state
        .folders
        .iter()
        .map(|(root, _)| root.as_path())
        .filter(|root| root.is_absolute() && file != *root && file.starts_with(root))
        .max_by_key(|root| root.components().count())
    else {
        return offers;
    };
    for extension in eligible(state) {
        if matches(extension.manifest.extra.get("activationEvents"), doc.language) {
            offers.insert(
                extension.path.as_path(),
                Offer { language: doc.language, file, folder, extension, disk },
            );
        }
    }
    offers
}

pub(crate) fn busy(state: &VsrAppState) -> bool {
    state.host.checking.is_some() || state.host.pending.is_some()
}

pub(crate) fn activate(state: &mut VsrAppState, package: &str, language: LanguageId) {
    let Some(offer) = offers(state)
        .into_values()
        .find(|offer| offer.extension.id == package && offer.language == language)
    else {
        state.toast(
            NotificationLevel::Warning,
            "Language activation is unavailable. Check the active file and refresh Extensions.",
        );
        return;
    };
    let doc = Document {
        language,
        file: offer.file.to_owned(),
        folder: offer.folder.to_owned(),
        disk: offer.disk,
        workspace: Workspace::capture(state),
        owner: state.host.owner.clone(),
        process: state.host.process.as_ref().map(|p| p.child.id()),
        identity: None,
    };
    let selection = Selection {
        extension: offer.extension.clone(),
        trigger: Trigger::Language(Box::new(doc)),
        target: EditTarget::capture(state),
    };
    begin(state, selection.extension.path.clone(), Some(selection));
}

pub(super) struct Document {
    language: LanguageId,
    file: PathBuf,
    folder: PathBuf,
    disk: FileSnapshot,
    workspace: Workspace,
    owner: Option<String>,
    process: Option<u32>,
    identity: Option<FolderIdentity>,
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("language", &self.language)
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

impl Document {
    pub(super) fn check_current(
        &self,
        state: &VsrAppState,
        ext: &InstalledExtension,
    ) -> Result<()> {
        ensure!(
            self.workspace.matches(state)
                && self.owner == state.host.owner
                && self.process == state.host.process.as_ref().map(|p| p.child.id())
                && !busy(state),
            "Profile, workspace or running host changed. Review activation again."
        );
        let offer = offers(state)
            .remove(ext.path.as_path())
            .context("Language activation is no longer available. Review Extensions.")?;
        ensure!(
            offer.extension == ext
                && offer.language == self.language
                && offer.file.as_os_str() == self.file.as_os_str()
                && offer.folder == self.folder
                && offer.disk == self.disk,
            "Active file, language or package changed. Review activation again."
        );
        Ok(())
    }

    // Shared locks exclude package edits made in another VSRustium window.
    // Recheck manual filesystem edits too, including a changed local module
    // with an unchanged package.json, before using an approved request.
    pub(super) fn verify(&mut self, extension: &InstalledExtension) -> Result<()> {
        let (manifest, identity) = read_folder(&extension.path)?;
        ensure!(
            manifest == extension.manifest
                && self.identity.as_ref().is_none_or(|old| *old == identity),
            "Extension files changed. Refresh Extensions and review activation again."
        );
        self.identity = Some(identity);
        ensure!(
            node_path(&self.folder.canonicalize()?)? == node_path(&self.folder)?
                && node_path(&self.file.canonicalize()?)? == node_path(&self.file)?
                && crate::file_access::regular(&self.file.symlink_metadata()?, false)
                && check_external_modification(&self.file, &self.disk)?
                    == ExternalChangeStatus::Unchanged,
            "Active file changed on disk. Check the editor before activating."
        );
        Ok(())
    }

    pub(super) fn description(&self) -> String {
        format!(
            "Event: onLanguage:{}\nEditor: {}\nWorkspace folder: {}\nProfile: {}\nActivation only. No command will be dispatched.",
            self.language.as_str(), super::review_path(&self.file), super::review_path(&self.folder),
            self.workspace.paths.profile_name().escape_debug()
        )
    }
}

#[cfg(test)]
mod tests;
