//! Palette-only requests. Never dispatch manifest IDs through the built-in
//! command router or use an installation from another editor.

use super::{begin, EditTarget, VsrAppState};
use crate::install::{managed, read_manifest};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    path::{Component, Path},
};
use vsr_core::NotificationLevel;
use vsr_lsp::{ExtensionManifest, ExtensionSource, InstalledExtension};

pub(crate) struct Offer<'a> {
    pub extension: &'a InstalledExtension,
    pub id: &'a str,
    pub title: &'a str,
}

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

// The trust dialog must be able to show the complete, unambiguous ID.
pub(super) fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 512
        && id.chars().all(|c| !c.is_whitespace() && c.escape_debug().count() == 1)
}

pub(crate) fn offers(state: &VsrAppState) -> Vec<Offer<'_>> {
    if state.extension_scope_error.is_some() {
        return Vec::new();
    }
    let mut packages = BTreeMap::new();
    for ext in
        state.extensions.extensions().iter().filter(|e| e.source == ExtensionSource::VsRustium)
    {
        // Even on case-sensitive filesystems a package ID must identify one installation.
        packages
            .entry(ext.id.to_ascii_lowercase())
            .and_modify(|slot| *slot = None)
            .or_insert(Some(ext));
    }
    let mut result = Vec::new();
    for (key, ext) in packages {
        let Some(ext) = ext else { continue };
        if state.host.owner.as_ref() == Some(&key)
            || !managed(&state.paths.data_dir, ext)
            || !state.extensions.is_enabled(ext)
            || !common_js(&ext.manifest)
        {
            continue;
        }
        // A contribution implies onCommand. Explicit events can also expose
        // commands with no contribution. Prefer a contributed title when both exist.
        let mut seen = HashSet::new();
        let contributions = ext.manifest.contributes.commands.iter().map(|cmd| {
            let id = cmd.command.as_str();
            let title = cmd.title.as_str();
            let title =
                if title.trim().is_empty() || title.len() > 512 || title.contains(char::is_control)
                {
                    id
                } else {
                    title
                };
            (id, title)
        });
        let events = ext
            .manifest
            .extra
            .get("activationEvents")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|event| event.as_str()?.strip_prefix("onCommand:"))
            .map(|id| (id, id));
        for (id, title) in contributions.chain(events) {
            if valid(id) && seen.insert(id) {
                result.push(Offer { extension: ext, id, title });
            }
        }
    }
    result
}

#[derive(Debug)]
pub(super) struct Selection {
    pub extension: InstalledExtension,
    pub command: String,
    target: Option<EditTarget>,
}

impl Selection {
    fn capture(state: &VsrAppState, package: &str, command: &str) -> Result<Self> {
        let offer = offers(state)
            .into_iter()
            .find(|item| item.extension.id == package && item.id == command)
            .context("Extension command is unavailable. Refresh Extensions.")?;
        Ok(Self {
            extension: offer.extension.clone(),
            command: command.to_owned(),
            target: EditTarget::capture(state),
        })
    }

    // Called from the worker under the shared installation lock.
    pub(super) fn verify(&self, folder: &Path, owner: Option<&str>) -> Result<()> {
        ensure!(
            folder == self.extension.path
                && owner.is_some_and(|id| id.eq_ignore_ascii_case(&self.extension.id))
                && read_manifest(folder)? == self.extension.manifest,
            "Selected package changed. Refresh Extensions and choose the command again."
        );
        Ok(())
    }

    pub(super) fn check_current(&self, state: &VsrAppState) -> Result<()> {
        ensure!(
            self.target == EditTarget::capture(state),
            "Editor or selection changed. Choose the command again."
        );
        ensure!(
            offers(state)
                .iter()
                .any(|offer| offer.id == self.command && offer.extension == &self.extension),
            "Extension changed. Refresh Extensions and choose the command again."
        );
        Ok(())
    }

    pub(super) fn description(&self) -> String {
        let editor = match &self.target {
            Some(target) => target.path.as_ref().map_or_else(
                || format!("Untitled (tab {})", target.tab),
                |path| path.display().to_string(),
            ),
            None => "No active text editor".to_owned(),
        };
        format!(
            "Command: {}\nPackage: {} @ {}\nEditor: {editor}\n",
            self.command,
            self.extension.id,
            self.extension.manifest.version.escape_debug()
        )
    }
}

pub(crate) fn activate_command(state: &mut VsrAppState, package: &str, command: &str) {
    match Selection::capture(state, package, command) {
        Ok(selection) => begin(state, selection.extension.path.clone(), Some(selection)),
        Err(error) => state.toast(NotificationLevel::Error, error.to_string()),
    }
}

#[cfg(test)]
mod tests;
