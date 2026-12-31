//! Shared eligibility and trust checks for manifest-driven activation.
use super::{on_command, on_language, on_workspace, trees::activation, EditTarget, VsrAppState};
use crate::install::{managed, read_manifest};
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Component, Path},
};
use vsr_lsp::{ExtensionManifest, ExtensionSource, InstalledExtension};

fn common_js(manifest: &ExtensionManifest) -> bool {
    let Some(main) = manifest.extra.get("main").and_then(Value::as_str) else {
        return false;
    };
    if main.is_empty()
        || main.contains(['\\', ':'])
        || main.contains(char::is_control)
        || !Path::new(main)
            .components()
            .all(|c| matches!(c, Component::CurDir | Component::Normal(_)))
    {
        return false;
    }
    match Path::new(main).extension().and_then(|ext| ext.to_str()) {
        Some("cjs") => true,
        Some("js") | None => manifest.extra.get("type").is_none_or(|kind| kind == "commonjs"),
        _ => false,
    }
}

pub(super) fn eligible(state: &VsrAppState) -> impl Iterator<Item = &InstalledExtension> {
    let mut packages = BTreeMap::new();
    if state.extension_scope_error.is_none() {
        for ext in
            state.extensions.extensions().iter().filter(|e| e.source == ExtensionSource::VsRustium)
        {
            // Even on case-sensitive filesystems a package ID must identify one installation.
            packages
                .entry(ext.id.to_ascii_lowercase())
                .and_modify(|slot| *slot = None)
                .or_insert(Some(ext));
        }
    }
    packages.into_iter().filter_map(move |(key, ext)| {
        let ext = ext?;
        (state.host.owner.as_ref() != Some(&key)
            && managed(&state.paths.data_dir, ext)
            && state.extensions.is_enabled(ext)
            && common_js(&ext.manifest))
        .then_some(ext)
    })
}

#[derive(Debug)]
pub(super) enum Trigger {
    SharedTests,
    FolderTests,
    Command(String),
    Language(Box<on_language::Document>),
    Workspace(Box<on_workspace::Marker>),
    View(Box<activation::View>),
}

#[derive(Debug)]
pub(super) struct Selection {
    pub extension: InstalledExtension,
    pub trigger: Trigger,
    pub target: Option<EditTarget>,
}

impl Selection {
    // Called from the worker under the shared installation lock.
    pub(super) fn verify(&self, folder: &Path, owner: Option<&str>) -> Result<()> {
        ensure!(
            folder == self.extension.path
                && owner.is_some_and(|id| id.eq_ignore_ascii_case(&self.extension.id))
                && read_manifest(folder)? == self.extension.manifest,
            "Selected package changed. Refresh Extensions and try again."
        );
        if let Trigger::Language(doc) = &self.trigger {
            doc.verify()?;
        }
        Ok(())
    }

    pub(super) fn check_current(&self, state: &VsrAppState) -> Result<()> {
        ensure!(
            self.target == EditTarget::capture(state),
            "Editor or selection changed. Try again."
        );
        match &self.trigger {
            Trigger::SharedTests => ensure!(
                state.folders.len() == 1
                    && super::adapters::selected(state).is_ok()
                    && eligible(state).any(|ext| ext == &self.extension),
                "Test extension or folder changed. Refresh Extensions and choose it again."
            ),
            Trigger::FolderTests => ensure!(
                eligible(state).any(|ext| ext == &self.extension),
                "Test extension changed or is disabled. Refresh Extensions and choose it again."
            ),
            Trigger::Command(command) => ensure!(
                on_command::offers(state)
                    .iter()
                    .any(|offer| offer.id == command && offer.extension == &self.extension),
                "Extension changed. Refresh Extensions and choose the command again."
            ),
            Trigger::Language(doc) => doc.check_current(state, &self.extension)?,
            Trigger::Workspace(marker) => marker.check_current(state, &self.extension)?,
            Trigger::View(view) => view.check_current(state, &self.extension)?,
        }
        Ok(())
    }

    pub(super) fn description(&self) -> String {
        let event = match &self.trigger {
            Trigger::SharedTests => {
                "This extension may not register a test controller. Test Explorer checks after activation.".to_owned()
            }
            Trigger::FolderTests => {
                "Test Explorer will check for a registered test controller.".to_owned()
            }
            Trigger::Language(doc) => doc.description(),
            Trigger::Workspace(marker) => marker.description(),
            Trigger::View(view) => view.description(self.target.as_ref()),
            Trigger::Command(command) => {
                let editor = match &self.target {
                    Some(target) => target.path.as_ref().map_or_else(
                        || format!("Untitled (tab {})", target.tab),
                        |path| super::review_path(path),
                    ),
                    None => "No active text editor".to_owned(),
                };
                format!("Command: {command}\nEditor: {editor}")
            }
        };
        format!(
            "{event}\nPackage: {} @ {}\n",
            self.extension.id,
            self.extension.manifest.version.escape_debug()
        )
    }
}
