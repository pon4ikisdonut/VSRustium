use crate::jsonc::parse_jsonc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use vsr_core::{Result, VsrError};

/// VS Code snippet body (either a single string or an array of lines).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SnippetBody {
    Line(String),
    Lines(Vec<String>),
}

impl SnippetBody {
    /// Renders the snippet body into a single newline-delimited string.
    #[must_use]
    pub fn as_text(&self) -> String {
        match self {
            Self::Line(s) => s.clone(),
            Self::Lines(lines) => lines.join("\n"),
        }
    }
}

/// VS Code snippet prefix (either a single trigger string or multiple triggers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SnippetPrefix {
    Single(String),
    Multiple(Vec<String>),
}

impl SnippetPrefix {
    #[must_use]
    pub fn prefixes(&self) -> Vec<&str> {
        match self {
            Self::Single(s) => vec![s.as_str()],
            Self::Multiple(list) => list.iter().map(String::as_str).collect(),
        }
    }
}

/// A single VS Code-compatible code snippet definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub prefix: SnippetPrefix,
    pub body: SnippetBody,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// Loads snippets from a VS Code JSON/JSONC snippets document.
pub fn load_snippets_from_json(json: &str) -> Result<BTreeMap<String, Snippet>> {
    parse_jsonc(json)
}

/// Loads all `.json` and `.code-snippets` files inside a directory.
pub fn load_snippets_dir(dir: &Path) -> Result<BTreeMap<String, Snippet>> {
    let mut all = BTreeMap::new();
    if !dir.is_dir() {
        return Ok(all);
    }

    let entries = std::fs::read_dir(dir).map_err(|e| VsrError::io_path(dir, e))?;
    for entry in entries {
        let entry = entry.map_err(|e| VsrError::io_path(dir, e))?;
        let path = entry.path();
        let is_snippet_file = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| matches!(ext, "json" | "code-snippets"));
        if !is_snippet_file {
            continue;
        }
        let raw = std::fs::read_to_string(&path).map_err(|e| VsrError::io_path(&path, e))?;
        let map = load_snippets_from_json(&raw)?;
        all.extend(map);
    }

    Ok(all)
}
