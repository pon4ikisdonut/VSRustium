use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ExtensionError;

/// Private VSRustium marker. A disabled package remains discoverable for management.
pub const DISABLED_MARKER: &str = ".vsrustium-disabled";

/// Origin of a discovered extension manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExtensionSource {
    /// Installed directly inside VSRustium's own extensions directory.
    VsRustium,
    /// Read-only metadata inspected from an existing `~/.vscode/extensions` installation.
    VsCodeReadOnly,
}

/// Parsed VS Code `package.json` extension manifest.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionManifest {
    pub name: String,
    #[serde(default)]
    pub publisher: String,
    pub display_name: Option<String>,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub engines: HashMap<String, String>,
    #[serde(default)]
    pub contributes: ExtensionContributes,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

impl ExtensionManifest {
    /// Returns the canonical `publisher.name` identifier.
    #[must_use]
    pub fn id(&self) -> String {
        if self.publisher.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.publisher, self.name)
        }
    }

    /// Returns the user-facing title (`displayName` if present, otherwise `name`).
    #[must_use]
    pub fn title(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }

    /// Parses an extension manifest from JSON text.
    pub fn parse_str(json: &str) -> Result<Self, ExtensionError> {
        let manifest: Self = serde_json::from_str(json)?;
        if manifest.name.trim().is_empty() {
            return Err(ExtensionError::MissingField("name"));
        }
        Ok(manifest)
    }

    /// Reads and parses a `package.json` file from disk.
    pub fn from_file(path: &Path) -> Result<Self, ExtensionError> {
        let text = std::fs::read_to_string(path)
            .map_err(|source| ExtensionError::IoPath { path: path.to_path_buf(), source })?;
        Self::parse_str(&text)
    }
}

/// VS Code `contributes` section covering themes, languages, grammars, snippets, commands, and
/// keybindings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtensionContributes {
    #[serde(default)]
    pub themes: Vec<ContributedTheme>,
    #[serde(default)]
    pub languages: Vec<ContributedLanguage>,
    #[serde(default)]
    pub grammars: Vec<ContributedGrammar>,
    #[serde(default)]
    pub snippets: Vec<ContributedSnippet>,
    #[serde(default)]
    pub commands: Vec<ContributedCommand>,
    /// Container names are extension-defined. The native tree host validates
    /// only the view kinds it supports, leaving other contributions intact.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub views: Value,
    #[serde(default)]
    pub keybindings: Vec<ContributedKeybinding>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContributedTheme {
    pub id: Option<String>,
    pub label: String,
    pub ui_theme: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContributedLanguage {
    pub id: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub filenames: Vec<String>,
    pub configuration: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContributedGrammar {
    pub language: Option<String>,
    pub scope_name: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContributedSnippet {
    pub language: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContributedCommand {
    pub command: String,
    pub title: String,
    pub category: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContributedKeybinding {
    pub command: String,
    pub key: String,
    pub mac: Option<String>,
    pub when: Option<String>,
}

/// Discovered extension entry combining manifest metadata and filesystem location.
#[derive(Debug, Clone, PartialEq)]
pub struct InstalledExtension {
    pub id: String,
    pub manifest: ExtensionManifest,
    pub path: PathBuf,
    pub source: ExtensionSource,
    /// Profile-wide package marker. Use ExtensionRegistry::is_enabled for this window.
    pub enabled: bool,
}

/// Read-only registry scanning VSRustium's extensions directory and optionally inspecting
/// `~/.vscode/extensions` metadata.
#[derive(Debug, Clone, Default)]
pub struct ExtensionRegistry {
    extensions: Vec<InstalledExtension>,
    // Paths distinguish the selected local installation from a second copy with the same ID.
    workspace_disabled: BTreeSet<PathBuf>,
}

impl ExtensionRegistry {
    /// Creates an empty extension registry.
    #[must_use]
    pub const fn new() -> Self {
        Self { extensions: Vec::new(), workspace_disabled: BTreeSet::new() }
    }

    /// Scans `dir` for immediate child directories containing a valid `package.json`.
    /// Returns the number of extensions added. Missing directories are treated as empty.
    pub fn scan_dir(
        &mut self,
        dir: &Path,
        source: ExtensionSource,
    ) -> Result<usize, ExtensionError> {
        if !dir.exists() {
            return Ok(0);
        }
        let entries = std::fs::read_dir(dir)
            .map_err(|err| ExtensionError::IoPath { path: dir.to_path_buf(), source: err })?;

        let mut added = 0;
        for entry in entries.flatten() {
            let ext_dir = entry.path();
            if !ext_dir.is_dir()
                || (source == ExtensionSource::VsRustium
                    && !entry.file_type().is_ok_and(|kind| kind.is_dir()))
            {
                continue;
            }
            let manifest_path = ext_dir.join("package.json");
            if !manifest_path.is_file()
                || (source == ExtensionSource::VsRustium
                    && !manifest_path
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024))
            {
                continue;
            }
            match ExtensionManifest::from_file(&manifest_path) {
                Ok(manifest) => {
                    let id = manifest.id();
                    if self.extensions.iter().any(|e| e.id == id && e.source == source) {
                        continue;
                    }
                    self.extensions.push(InstalledExtension {
                        id,
                        manifest,
                        enabled: source == ExtensionSource::VsCodeReadOnly
                            || matches!(ext_dir.join(DISABLED_MARKER).symlink_metadata(),
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound),
                        path: ext_dir,
                        source,
                    });
                    added += 1;
                }
                Err(err) => {
                    tracing::debug!(path = %manifest_path.display(), error = %err, "Skipping invalid extension manifest");
                }
            }
        }

        self.extensions.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(added)
    }

    /// Scans VSRustium's extensions directory and optionally `~/.vscode/extensions` (read-only).
    pub fn scan_default_dirs(&mut self, app_extensions_dir: &Path, include_vscode_readonly: bool) {
        if let Err(err) = self.scan_dir(app_extensions_dir, ExtensionSource::VsRustium) {
            tracing::debug!(error = %err, "Failed scanning VSRustium extensions dir");
        }
        if include_vscode_readonly {
            if let Some(vscode_dir) = default_vscode_extensions_dir() {
                if let Err(err) = self.scan_dir(&vscode_dir, ExtensionSource::VsCodeReadOnly) {
                    tracing::debug!(error = %err, "Failed scanning VS Code extensions dir");
                }
            }
        }
    }

    /// Returns all discovered extensions.
    #[must_use]
    pub fn extensions(&self) -> &[InstalledExtension] {
        &self.extensions
    }

    /// Replace the current workspace's local exclusions without mutating package metadata.
    pub fn set_workspace_disabled(&mut self, paths: BTreeSet<PathBuf>) {
        self.workspace_disabled = paths;
    }

    #[must_use]
    pub fn workspace_disabled(&self, ext: &InstalledExtension) -> bool {
        ext.source == ExtensionSource::VsRustium && self.workspace_disabled.contains(&ext.path)
    }

    /// Contributions and activation require both the profile and the workspace to allow them.
    #[must_use]
    pub fn is_enabled(&self, ext: &InstalledExtension) -> bool {
        ext.enabled && !self.workspace_disabled(ext)
    }

    /// Apply one completed local operation without rescanning the filesystem on the UI thread.
    /// A read-only VS Code entry with the same identifier belongs to a different registry.
    pub fn update_local(&mut self, id: &str, replacement: Option<InstalledExtension>) {
        self.extensions.retain(|ext| {
            ext.source != ExtensionSource::VsRustium || !ext.id.eq_ignore_ascii_case(id)
        });
        if let Some(ext) = replacement {
            self.extensions.push(ext);
            self.extensions.sort_by(|a, b| a.id.cmp(&b.id));
        }
    }

    /// Look up the VSRustium copy only, even when inspecting another editor's extensions.
    pub fn local(&self, id: &str) -> Option<&InstalledExtension> {
        self.extensions
            .iter()
            .find(|e| e.source == ExtensionSource::VsRustium && e.id.eq_ignore_ascii_case(id))
    }

    /// Filters discovered extensions by case-insensitive substring match against ID, title, or
    /// description.
    #[must_use]
    pub fn search(&self, query: &str) -> Vec<&InstalledExtension> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return self.extensions.iter().collect();
        }
        if let Some(id) = q.strip_prefix("@id:") {
            return self
                .extensions
                .iter()
                .filter(|e| e.id.eq_ignore_ascii_case(id.trim()))
                .collect();
        }
        let (prefix, text) = q.split_once(' ').unwrap_or((&q, ""));
        let (enabled, query) = match prefix {
            "@enabled" => (Some(true), text.trim()),
            "@disabled" => (Some(false), text.trim()),
            "@installed" => (None, text.trim()),
            _ => (None, q.as_str()),
        };
        self.extensions
            .iter()
            .filter(|ext| enabled.is_none_or(|value| self.is_enabled(ext) == value))
            .filter(|ext| {
                query.is_empty()
                    || ext.id.to_ascii_lowercase().contains(query)
                    || ext.manifest.title().to_ascii_lowercase().contains(query)
                    || ext.manifest.description.to_ascii_lowercase().contains(query)
            })
            .collect()
    }

    /// Finds an extension by canonical `publisher.name` ID.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&InstalledExtension> {
        self.extensions.iter().find(|ext| ext.id.eq_ignore_ascii_case(id))
    }

    /// Lists all contributed color themes across loaded extensions.
    #[must_use]
    pub fn all_themes(&self) -> Vec<(&InstalledExtension, &ContributedTheme)> {
        self.extensions
            .iter()
            .filter(|e| self.is_enabled(e))
            .flat_map(|ext| ext.manifest.contributes.themes.iter().map(move |t| (ext, t)))
            .collect()
    }

    /// Lists all contributed language definitions across loaded extensions.
    #[must_use]
    pub fn all_languages(&self) -> Vec<(&InstalledExtension, &ContributedLanguage)> {
        self.extensions
            .iter()
            .filter(|e| self.is_enabled(e))
            .flat_map(|ext| ext.manifest.contributes.languages.iter().map(move |l| (ext, l)))
            .collect()
    }

    /// Lists all contributed commands across loaded extensions.
    #[must_use]
    pub fn all_commands(&self) -> Vec<(&InstalledExtension, &ContributedCommand)> {
        self.extensions
            .iter()
            .filter(|e| self.is_enabled(e))
            .flat_map(|ext| ext.manifest.contributes.commands.iter().map(move |c| (ext, c)))
            .collect()
    }

    /// Lists all contributed keybindings across loaded extensions.
    #[must_use]
    pub fn all_keybindings(&self) -> Vec<(&InstalledExtension, &ContributedKeybinding)> {
        self.extensions
            .iter()
            .filter(|e| self.is_enabled(e))
            .flat_map(|ext| ext.manifest.contributes.keybindings.iter().map(move |k| (ext, k)))
            .collect()
    }
}

/// Returns the default `~/.vscode/extensions` directory path if the home directory can be resolved.
#[must_use]
pub fn default_vscode_extensions_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".vscode").join("extensions"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_MANIFEST: &str = r#"{
        "name": "sample-theme",
        "publisher": "acme",
        "displayName": "Acme Sample Theme",
        "version": "1.2.3",
        "description": "A clean dark theme and language pack",
        "categories": ["Themes"],
        "engines": { "vscode": "^1.85.0" },
        "contributes": {
            "themes": [
                { "id": "acme-dark", "label": "Acme Dark", "uiTheme": "vs-dark", "path": "./themes/dark.json" }
            ],
            "languages": [
                { "id": "acme", "aliases": ["Acme"], "extensions": [".acme"] }
            ],
            "grammars": [
                { "language": "acme", "scopeName": "source.acme", "path": "./syntaxes/acme.tmLanguage.json" }
            ],
            "snippets": [
                { "language": "acme", "path": "./snippets/acme.json" }
            ],
            "commands": [
                { "command": "acme.sayHello", "title": "Say Hello", "category": "Acme" }
            ],
            "keybindings": [
                { "command": "acme.sayHello", "key": "ctrl+alt+h", "when": "editorTextFocus" }
            ]
        }
    }"#;

    #[test]
    fn parses_vscode_package_json_manifest() {
        let manifest = ExtensionManifest::parse_str(SAMPLE_MANIFEST).expect("parse manifest");
        assert_eq!(manifest.id(), "acme.sample-theme");
        assert_eq!(manifest.title(), "Acme Sample Theme");
        assert_eq!(manifest.version, "1.2.3");
        assert_eq!(manifest.contributes.themes.len(), 1);
        assert_eq!(manifest.contributes.languages.len(), 1);
        assert_eq!(manifest.contributes.grammars.len(), 1);
        assert_eq!(manifest.contributes.snippets.len(), 1);
        assert_eq!(manifest.contributes.commands.len(), 1);
        assert_eq!(manifest.contributes.keybindings.len(), 1);
    }

    #[test]
    fn rejects_manifest_without_name() {
        let err = ExtensionManifest::parse_str(r#"{ "name": "  " }"#).expect_err("missing name");
        assert!(matches!(err, ExtensionError::MissingField("name")));
    }

    #[test]
    fn disabled_local_packages_stay_manageable_without_contributing_resources() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("acme.sample-theme");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("package.json"), SAMPLE_MANIFEST).unwrap();
        std::fs::File::create_new(dir.join(DISABLED_MARKER)).unwrap();
        let mut registry = ExtensionRegistry::new();
        registry.scan_dir(tmp.path(), ExtensionSource::VsRustium).unwrap();
        assert_eq!(registry.search("@disabled acme").len(), 1);
        assert_eq!(registry.search("@installed").len(), 1);
        assert_eq!(registry.search("@id:ACME.SAMPLE-THEME").len(), 1);
        assert!(registry.search("@enabled").is_empty());
        assert!(registry.all_themes().is_empty());
        assert!(registry.all_commands().is_empty());
        assert!(registry.all_keybindings().is_empty());
        assert!(registry.all_languages().is_empty());

        let id = "acme.sample-theme";
        let mut enabled = registry.local(id).unwrap().clone();
        enabled.enabled = true;
        registry.update_local(id, Some(enabled));
        assert_eq!(registry.all_themes().len(), 1);
        registry.scan_dir(tmp.path(), ExtensionSource::VsCodeReadOnly).unwrap();
        registry.update_local(id, None);
        assert!(registry.local(id).is_none());
        assert_eq!(registry.get(id).unwrap().source, ExtensionSource::VsCodeReadOnly);
        assert!(dir.join(DISABLED_MARKER).is_file());
    }

    #[test]
    fn workspace_filters_only_the_local_copy_with_the_selected_path() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("acme.sample-theme");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("package.json"), SAMPLE_MANIFEST).unwrap();
        let mut registry = ExtensionRegistry::new();
        registry.scan_dir(tmp.path(), ExtensionSource::VsRustium).unwrap();
        registry.scan_dir(tmp.path(), ExtensionSource::VsCodeReadOnly).unwrap();
        registry.set_workspace_disabled(BTreeSet::from([dir]));
        let local = registry.local("acme.sample-theme").unwrap();
        assert!(local.enabled && !registry.is_enabled(local));
        assert_eq!(registry.search("@disabled"), [local]);
        let visible = registry.search("@enabled");
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].source, ExtensionSource::VsCodeReadOnly);
        assert_eq!(registry.all_themes()[0].0, visible[0]);
        assert_eq!(registry.all_commands().len(), 1);
        registry.set_workspace_disabled(BTreeSet::new());
        assert_eq!(registry.search("@enabled").len(), 2);
    }

    #[test]
    fn scans_extension_directory_and_indexes_contributions() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ext_dir = tmp.path().join("acme.sample-theme-1.2.3");
        std::fs::create_dir_all(&ext_dir).expect("mkdir");
        std::fs::write(ext_dir.join("package.json"), SAMPLE_MANIFEST).expect("write manifest");

        let mut registry = ExtensionRegistry::new();
        let count = registry.scan_dir(tmp.path(), ExtensionSource::VsRustium).expect("scan");
        assert_eq!(count, 1);
        assert_eq!(registry.extensions().len(), 1);
        assert_eq!(registry.all_themes().len(), 1);
        assert_eq!(registry.all_commands().len(), 1);
        assert_eq!(registry.search("dark").len(), 1);
        assert!(registry.search("nonexistent").is_empty());
        assert!(registry.get("acme.sample-theme").is_some());
    }
}
