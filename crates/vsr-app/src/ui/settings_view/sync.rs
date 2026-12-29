//! Explicit, per-profile exchange through a file selected at each use.
//! No persistent binding, network client, background watcher or workspace layer.
mod files;
mod panel;
mod shortcuts;
#[cfg(test)]
mod tests;

use super::{Document, Scope, VsrAppState};
use crate::folder_settings::{INLAY_HINTS, SEMANTIC};
use crate::jsonc::member_range;
use anyhow::{ensure, Context, Result};
pub(crate) use files::Snapshot;
use serde::Deserialize;
use serde_json::{Map, Value};
pub(crate) use shortcuts::duplicate_shortcuts;
use std::collections::BTreeSet;
use std::path::PathBuf;
use vsr_config::SettingsPatch;
use vsr_workspace::EditorWrite;

pub(super) use panel::{Outcome, Panel};

const FORMAT: &str = "vsrustium.editor-settings.v1";
const SUFFIX: &str = ".vsrustium-settings.json";
pub(crate) const PROFILE_LIMIT: u64 = vsr_config::MAX_CONFIG_BYTES;
const FILE_LIMIT: u64 = 16 * 1024;
const PARAMETER_HINTS: &str = "editor.parameterHints.enabled";

// No free-form strings, file operations, extensions, commands or paths.
// Only typed editor preferences, including default values, cross this boundary.
const KEYS: &[&str] = &[
    "editor.fontSize",
    "editor.tabSize",
    "editor.insertSpaces",
    "editor.wordWrap",
    "editor.lineNumbers",
    "editor.minimap.enabled",
    "editor.minimap.maxColumn",
    "editor.minimap.scale",
    "editor.stickyScroll.enabled",
    "editor.renderWhitespace",
    "editor.cursorBlinking",
    "editor.bracketPairColorization.enabled",
    "editor.autoClosingBrackets",
    INLAY_HINTS,
    PARAMETER_HINTS,
    SEMANTIC,
];

type Values = Map<String, Value>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exchange {
    format: String,
    settings: SettingsPatch,
}

// These three editor settings live in SettingsPatch.extra. Only their exact
// supported modes can cross profiles. None means follow the color theme.
fn visual_mode(key: &str, value: &Value) -> Result<Option<bool>> {
    match (key, value) {
        (INLAY_HINTS | PARAMETER_HINTS | SEMANTIC, Value::Bool(on)) => Ok(Some(*on)),
        (INLAY_HINTS, Value::String(s)) if s == "on" => Ok(Some(true)),
        (INLAY_HINTS, Value::String(s)) if s == "off" => Ok(Some(false)),
        (SEMANTIC, Value::String(s)) if s == "configuredByTheme" => Ok(None),
        _ => anyhow::bail!("Unsupported preference or value for {key}."),
    }
}

fn decode(bytes: &[u8]) -> Result<Values> {
    // Check the original keys before deserialization can discard a null or
    // flatten an unknown setting. Deserialize the *bytes* again to reject
    // duplicate fields and check enum values, numeric types and ranges.
    let raw: Value = serde_json::from_slice(bytes).context("Invalid sync file. Expected JSON.")?;
    let fields = raw["settings"].as_object().context("Expected a settings object.")?;
    ensure!(
        !fields.is_empty()
            && fields.iter().all(|(key, value)| {
                KEYS.contains(&key.as_str())
                    && (value.is_boolean() || value.is_number() || value.is_string())
            }),
        "Sync file contains unsupported preferences."
    );
    let exchange: Exchange =
        serde_json::from_slice(bytes).context("Invalid sync file structure or values.")?;
    ensure!(exchange.format == FORMAT, "Unrecognized sync file.");
    if !exchange.settings.extra.is_empty() {
        let json = std::str::from_utf8(bytes)?;
        let body = &json[member_range(json, "settings")?.context("Missing settings")?];
        for (key, value) in &exchange.settings.extra {
            visual_mode(key, value)?;
            // Flattened maps would silently keep the last duplicate.
            member_range(body, key)?;
        }
    }
    exchange.settings.validate()?;
    let checked = serde_json::to_value(exchange.settings)?;
    let checked = checked.as_object().context("Invalid editor preferences.")?;
    ensure!(checked.len() == fields.len(), "Invalid editor preferences.");
    Ok(checked.clone())
}

fn encode(values: &Values) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(&serde_json::json!({
        "format": FORMAT,
        "settings": values,
    }))?;
    bytes.push(b'\n');
    // Apply the same validation before writing anything outside this profile.
    ensure!(decode(&bytes)? == *values, "Preferences cannot be represented safely.");
    Ok(bytes)
}

/// Both local profile creation and file sync export the same typed editor
/// values, including defaults. Never serialize the full settings object.
pub(crate) fn editor_preferences(resolved: &Value, source: &str) -> Result<Values> {
    let mut values = Values::new();
    for &key in KEYS {
        let value = match (key, resolved.get(key)) {
            (INLAY_HINTS, None) => "on".into(),
            (PARAMETER_HINTS, None) => true.into(),
            (SEMANTIC, None) => "configuredByTheme".into(),
            (INLAY_HINTS | PARAMETER_HINTS | SEMANTIC, Some(value)) => {
                member_range(source, key)?;
                visual_mode(key, value)?;
                value.clone()
            }
            _ => resolved[key].clone(),
        };
        values.insert(key.to_owned(), value);
    }
    encode(&values)?;
    Ok(values)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Import,
    Export,
}

#[derive(Clone)]
struct Review {
    profile: Snapshot,
    file: Snapshot,
    local: Values,
    shared: Values,
    selected: BTreeSet<&'static str>,
    direction: Direction,
}

impl Review {
    fn open(state: &VsrAppState, doc: &Document, path: PathBuf, create: bool) -> Result<Self> {
        ensure!(
            doc.scope == Scope::User
                && doc.path == state.paths.settings_path()
                && !doc.dirty()
                && !doc.raw
                && doc.error.is_none(),
            "Save or reload User settings first."
        );
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        ensure!(
            name.len() > SUFFIX.len()
                && name.ends_with(SUFFIX)
                && !name.contains(':')
                && !name.chars().any(char::is_control),
            "Choose a file ending in {SUFFIX}."
        );
        let (profile, original) = Snapshot::read(&doc.path, PROFILE_LIMIT)?;
        ensure!(
            original.as_deref().unwrap_or_default() == doc.source.as_bytes(),
            "User settings changed. Reload Settings before syncing."
        );
        // A Value would keep just the last duplicate. Check the raw JSONC
        // before taking any profile values into the transfer preview.
        let json = vsr_config::strip_jsonc(&doc.source);
        if !json.trim().is_empty() {
            serde_json::from_str::<SettingsPatch>(&json)
                .context("Resolve duplicate or invalid keys in User settings before syncing.")?;
        }
        let (file, source) = Snapshot::read(&path, FILE_LIMIT)?;
        ensure!(
            source.is_none() == create,
            "Use Open Sync File for an existing file, or New Sync File for an unused name."
        );
        ensure!(profile.path != file.path, "Select a separate sync file.");
        let targets = [&profile.path, &file.path, &path, &doc.path];
        ensure!(
            !state
                .tabs
                .iter()
                .filter_map(|tab| tab.file_path())
                .any(|candidate| targets.iter().any(|target| candidate == target.as_path())),
            "Close the editor tabs for User settings and the sync file first."
        );
        let local = editor_preferences(&doc.values, &doc.source)?;
        let shared = source.as_deref().map(decode).transpose()?.unwrap_or_default();
        Ok(Self {
            profile,
            file,
            local,
            shared,
            selected: if create {
                // Keep default-only exports readable by earlier v1 clients.
                KEYS.iter()
                    .copied()
                    .filter(|&key| {
                        !matches!(key, INLAY_HINTS | PARAMETER_HINTS | SEMANTIC)
                            || doc.overrides.get(key).is_some()
                    })
                    .collect()
            } else {
                BTreeSet::new()
            },
            direction: if create { Direction::Export } else { Direction::Import },
        })
    }

    fn differs(&self, key: &str) -> bool {
        let Some(shared) = self.shared.get(key) else {
            return self.direction == Direction::Export;
        };
        let local = &self.local[key];
        // The editor treats boolean and string inlay modes identically. Keep
        // the original representation when exporting unrelated preferences.
        if key == INLAY_HINTS {
            return visual_mode(key, local).ok() != visual_mode(key, shared).ok();
        }
        local != shared
    }

    fn apply(&self, state: &VsrAppState, doc: &mut Document) -> Result<()> {
        ensure!(
            !self.selected.is_empty()
                && self.selected.iter().all(|&key| KEYS.contains(&key) && self.differs(key)),
            "Select the differences you want to copy."
        );
        let mut next = None;
        let bytes = match self.direction {
            Direction::Import => {
                let changes = self
                    .selected
                    .iter()
                    .map(|&key| (key.to_owned(), self.shared[key].clone()))
                    .collect();
                let updated = doc.edit_user_keys(&changes)?;
                let bytes = updated.source.as_bytes().to_vec();
                ensure!(bytes.len() as u64 <= PROFILE_LIMIT, "User settings exceed 1 MiB.");
                next = Some(updated);
                bytes
            }
            Direction::Export => {
                let mut merged = self.shared.clone();
                for &key in &self.selected {
                    merged.insert(key.to_owned(), self.local[key].clone());
                }
                encode(&merged)?
            }
        };
        // Try-lock both paths so neither a settings save nor another window's
        // sync can slip between the last comparison and the one approved write.
        let profile = EditorWrite::try_begin(&self.profile.path)?;
        let file = EditorWrite::try_begin(&self.file.path)?;
        let current = Self::open(state, doc, self.file.requested.clone(), self.file.new_file())?;
        ensure!(
            self.profile == current.profile
                && self.file == current.file
                && self.local == current.local,
            "Settings changed after preview. Open the sync file again to compare."
        );
        if let Some(updated) = next {
            self.profile.commit(profile, &bytes)?;
            *doc = updated;
        } else {
            self.file.commit(file, &bytes)?;
        }
        Ok(())
    }
}
