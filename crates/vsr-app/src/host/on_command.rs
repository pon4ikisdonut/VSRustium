//! Palette-only requests. Never dispatch manifest IDs through the built-in
//! command router or use an installation from another editor.

use super::{
    begin,
    selection::{eligible, Selection, Trigger},
    EditTarget, VsrAppState,
};
use serde_json::Value;
use std::collections::HashSet;
use vsr_core::NotificationLevel;
use vsr_lsp::InstalledExtension;

pub(crate) struct Offer<'a> {
    pub extension: &'a InstalledExtension,
    pub id: &'a str,
    pub title: &'a str,
}

// The trust dialog must be able to show the complete, unambiguous ID.
pub(super) fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 512
        && id.chars().all(|c| !c.is_whitespace() && c.escape_debug().count() == 1)
}

pub(crate) fn offers(state: &VsrAppState) -> Vec<Offer<'_>> {
    let mut result = Vec::new();
    for ext in eligible(state) {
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

pub(crate) fn activate_command(state: &mut VsrAppState, package: &str, command: &str) {
    let Some(offer) =
        offers(state).into_iter().find(|item| item.extension.id == package && item.id == command)
    else {
        state.toast(
            NotificationLevel::Error,
            "Extension command is unavailable. Refresh Extensions.",
        );
        return;
    };
    let selection = Selection {
        extension: offer.extension.clone(),
        trigger: Trigger::Command(command.to_owned()),
        target: EditTarget::capture(state),
    };
    begin(state, selection.extension.path.clone(), Some(selection));
}

#[cfg(test)]
mod tests;
