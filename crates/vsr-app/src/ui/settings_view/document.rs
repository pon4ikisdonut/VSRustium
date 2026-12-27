//! Editing one scope must preserve all surrounding JSONC, especially workspace folders and tasks.

use std::{
    fs, io,
    ops::Range,
    path::{Path, PathBuf},
};

use crate::folder_settings::{apply_workspace, read_folder, validate_folder_size, Scope};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use vsr_config::{parse_jsonc_value, Settings};

#[derive(Default, Clone)]
pub(super) struct Document {
    pub path: PathBuf,
    pub scope: Scope,
    pub source: String,
    pub draft: String,
    pub values: Value,
    pub overrides: Value,
    pub error: Option<String>,
    pub raw: bool,
    // Snapshot of the *whole* workspace for conflict detection. Only source and draft
    // are exposed to the JSON editor, so Reset can never remove tasks or root entries.
    pub outer: Option<String>,
    pub parent_workspace: Option<PathBuf>,
}

impl Document {
    pub fn open(path: PathBuf, user: &Path, scope: Scope, workspace_file: Option<&Path>) -> Self {
        let mut doc = Self {
            path,
            scope,
            parent_workspace: workspace_file.filter(|_| scope == Scope::Folder).map(Path::to_owned),
            ..Self::default()
        };
        if let Err(err) = doc.load(user) {
            doc.error = Some(err.to_string());
            doc.raw = true;
        }
        doc
    }

    pub fn dirty(&self) -> bool {
        if self.source.trim().is_empty() {
            self.draft != "{}\n" && self.draft != self.source
        } else {
            self.draft != self.source
        }
    }

    fn load(&mut self, user: &Path) -> Result<()> {
        self.source = match self.scope {
            Scope::Folder => read_folder(&self.path)?,
            Scope::SavedWorkspace => {
                let outer = fs::read_to_string(&self.path)?;
                let value = parse_jsonc_value(&outer)?;
                ensure!(value.is_object(), "Expected an object in the workspace file");
                let layer = match member_range(&outer, "settings")? {
                    Some(span) => outer[span].to_owned(),
                    None => String::new(),
                };
                self.outer = Some(outer);
                layer
            }
            _ => match fs::read_to_string(&self.path) {
                Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
                result => result?,
            },
        };
        self.draft = self.source.clone();
        if self.draft.trim().is_empty() {
            self.draft = "{}\n".into();
        }
        self.overrides = parse_jsonc_value(&self.source)?;
        self.values = serde_json::to_value(self.resolved(user, &self.overrides)?)?;
        Ok(())
    }

    fn resolved(&self, user: &Path, overrides: &Value) -> Result<Settings> {
        let mut base = if self.scope == Scope::User {
            Settings::default()
        } else {
            Settings::load_from_file(user)?
        };
        if let Some(file) = &self.parent_workspace {
            apply_workspace(&mut base, file)?;
        }
        self.scope.apply(&mut base, overrides.clone())?;
        Ok(base)
    }

    pub fn save(&mut self, user: &Path, text: String) -> Result<()> {
        if self.scope == Scope::Folder {
            validate_folder_size(&text)?;
        }
        let overrides = parse_jsonc_value(&text)?;
        let values = serde_json::to_value(self.resolved(user, &overrides)?)?;
        let (outer, text) = if self.scope == Scope::SavedWorkspace {
            let original = self.outer.as_deref().context("Reload a valid workspace first")?;
            let outer = replace_settings(original, &text, &overrides)?;
            // Comments surrounding the nested object now belong to the outer JSONC.
            // Keep them there once, even when the next edit uses a checkbox or dropdown.
            let span = member_range(&outer, "settings")?.context("Missing settings object")?;
            let layer = outer[span].to_owned();
            (Some(outer), layer)
        } else {
            (None, text)
        };
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        vsr_workspace::read_modify_write_locked(&self.path, |bytes| {
            if bytes != self.outer.as_ref().unwrap_or(&self.source).as_bytes() {
                return Err(
                    io::Error::other("Settings changed on disk. Reload before saving.").into()
                );
            }
            Ok(outer.as_ref().unwrap_or(&text).as_bytes().to_vec())
        })?;
        self.outer = outer;
        self.values = values;
        self.overrides = overrides;
        self.draft = text.clone();
        self.source = text;
        self.error = None;
        Ok(())
    }

    /// Edit a single scalar in place. Nested language overrides, comments and formatting
    /// elsewhere in the file should survive even a one-click checkbox change.
    pub fn edit(&self, key: &str, value: Option<Value>) -> Result<String> {
        let mut text = self.source.clone();
        if vsr_config::strip_jsonc(&text).trim().is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str("{}\n");
        }
        let mut expected = self.overrides.clone();
        let mut tokens = top_level_tokens(&text).collect::<Vec<_>>().into_iter();
        let start = tokens.next().ok_or_else(|| anyhow::anyhow!("Missing settings object"))?.end;
        let mut found = false;
        while let Some(name) = tokens.next() {
            if &text[name.clone()] == "}" {
                break;
            }
            let _colon = tokens.next();
            let Some(scalar) = tokens.next() else {
                break;
            };
            let next = tokens.next();
            if serde_json::from_str::<String>(&text[name.clone()])? == key {
                match &value {
                    Some(v) => text.replace_range(scalar, &v.to_string()),
                    None => {
                        let end =
                            next.filter(|r| &text[r.clone()] == ",").map_or(scalar.end, |r| r.end);
                        text.replace_range(name.start..end, "");
                    }
                }
                found = true;
                break;
            }
        }
        if let Some(value) = value {
            if !found {
                let comma =
                    if expected.as_object().is_some_and(|o| o.is_empty()) { "" } else { "," };
                let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
                let newline = if text[start..].starts_with(eol) { "" } else { eol };
                text.insert_str(start, &format!("{eol}    \"{key}\": {value}{comma}{newline}"));
            }
            expected[key] = value;
        } else if let Some(map) = expected.as_object_mut() {
            map.remove(key);
        }
        ensure!(
            parse_jsonc_value(&text)? == expected,
            "Cannot safely edit this key. Open settings.json."
        );
        Ok(text)
    }

    /// Build the entire import first. The caller swaps this in only after
    /// validating both files under their locks and committing a single write.
    pub(super) fn edit_user_keys(&self, changes: &serde_json::Map<String, Value>) -> Result<Self> {
        ensure!(self.scope == Scope::User && !self.dirty(), "Save the User settings draft first.");
        let mut next = self.clone();
        for (key, value) in changes {
            next.source = next.edit(key, Some(value.clone()))?;
            next.overrides = parse_jsonc_value(&next.source)?;
        }
        next.draft.clone_from(&next.source);
        next.values = serde_json::to_value(next.resolved(&next.path, &next.overrides)?)?;
        Ok(next)
    }
}

// Return the complete token range, including nested objects and arrays. Duplicate
// settings members are ambiguous: don't risk changing the wrong one.
fn member_range(text: &str, key: &str) -> Result<Option<Range<usize>>> {
    let mut tokens = top_level_tokens(text);
    tokens.next().context("Missing workspace object")?;
    let mut found = None;
    while let Some(name) = tokens.next() {
        if &text[name.clone()] == "}" {
            break;
        }
        tokens.next().context("Missing colon")?;
        let span = tokens.next().context("Missing workspace value")?;
        if serde_json::from_str::<String>(&text[name])? == key {
            ensure!(found.is_none(), "Duplicate {key} in the workspace");
            found = Some(span);
        }
        tokens.next();
    }
    Ok(found)
}

/// Retain comments and custom keys inside an existing folders array when
/// renaming labels or rebasing relative paths during Save Workspace As.
pub(super) fn edit_folder_entries(doc: &Document, folders: &Value) -> Result<Option<String>> {
    let Some(span) = member_range(&doc.source, "folders")? else { return Ok(None) };
    let old = doc.overrides["folders"].as_array().context("Expected folders array")?;
    let new = folders.as_array().context("Expected folders array")?;
    if old.len() != new.len() {
        return Ok(None);
    }
    let raw = &doc.source[span.clone()];
    let entries: Vec<_> =
        top_level_tokens(raw).filter(|r| raw[r.clone()].starts_with('{')).collect();
    ensure!(entries.len() == old.len(), "Cannot safely edit workspace folders");
    let mut result = doc.source.clone();
    // Apply edits in reverse so a replacement cannot shift the following offsets.
    for ((before, after), range) in old.iter().zip(new).zip(entries).rev() {
        if before == after {
            continue;
        }
        let mut entry = Document {
            source: raw[range.clone()].into(),
            overrides: before.clone(),
            ..Default::default()
        };
        for key in ["name", "path"] {
            if entry.overrides.get(key) != after.get(key) {
                member_range(&entry.source, key)?;
                entry.source = entry.edit(key, after.get(key).cloned())?;
                entry.overrides = parse_jsonc_value(&entry.source)?;
            }
        }
        if entry.overrides != *after {
            return Ok(None);
        }
        result.replace_range(span.start + range.start..span.start + range.end, &entry.source);
    }
    let mut expected = doc.overrides.clone();
    expected["folders"] = folders.clone();
    ensure!(parse_jsonc_value(&result)? == expected, "Cannot safely edit workspace folders");
    Ok(Some(result))
}

fn replace_settings(source: &str, text: &str, layer: &Value) -> Result<String> {
    let mut expected = parse_jsonc_value(source)?;
    let mut result = source.to_owned();
    let mut raw = text.trim().to_owned();
    if vsr_config::strip_jsonc(&raw).trim().is_empty() {
        raw.push_str("\n{}");
    }
    if !raw.ends_with('}') {
        raw.push('\n'); // Never let a final // comment swallow the following separator.
    }
    match member_range(source, "settings")? {
        Some(span) => result.replace_range(span, &raw),
        None => {
            let start = top_level_tokens(source).next().context("Missing workspace object")?.end;
            let comma = if expected.as_object().is_some_and(|o| o.is_empty()) { "" } else { "," };
            let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
            result.insert_str(start, &format!("{newline}    \"settings\": {raw}{comma}{newline}"));
        }
    }
    expected["settings"] = layer.clone();
    ensure!(parse_jsonc_value(&result)? == expected, "Cannot safely edit the workspace settings");
    Ok(result)
}

// Input has already passed the JSONC parser. Skip trivia and treat nested values as one token.
fn top_level_tokens(text: &str) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    let bytes = text.as_bytes();
    let mut i = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let mut root = true;
    std::iter::from_fn(move || {
        let mut start = None;
        let mut depth = 0;
        while i < bytes.len() {
            let at = i;
            let c = bytes[i];
            i += 1;
            match c {
                b'/' if bytes.get(i) == Some(&b'/') => {
                    i += text[i..].find('\n').unwrap_or(bytes.len() - i);
                    continue;
                }
                b'/' => {
                    i += text[i..].find("*/")? + 2;
                    continue;
                }
                b'"' => {
                    while i < bytes.len() {
                        i += 1;
                        match bytes[i - 1] {
                            b'\\' => i += 1,
                            b'"' => break,
                            _ => {}
                        }
                    }
                }
                b'{' | b'[' if root => root = false,
                b'{' | b'[' => depth += 1,
                b'}' | b']' if depth > 0 => depth -= 1,
                c if c.is_ascii_whitespace() => continue,
                b'0'..=b'9' | b'-' | b'n' | b't' | b'f' => {
                    while bytes
                        .get(i)
                        .is_some_and(|c| c.is_ascii_alphanumeric() || b".-+".contains(c))
                    {
                        i += 1;
                    }
                }
                _ => {}
            }
            start.get_or_insert(at);
            if depth == 0 {
                return Some(start?..i);
            }
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_layers_preserve_jsonc_and_precedence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let user = dir.path().join("settings.json");
        let project = dir.path().join(".vscode/settings.json");
        let source = r#"// optional { comment
{
    "[rust]": {"editor.tabSize": 7},
    "custom": ["}", {"a": "//"}],
    /* keep */ "editor.tabSize": 3,
}"#;
        fs::write(&user, source)?;
        let mut ws = Document::open(project.clone(), &user, Scope::Workspace, None);
        assert_eq!(ws.values["editor.tabSize"], 3);
        let text = ws.edit("editor.tabSize", Some(6.into()))?;
        ws.save(&user, text)?;
        assert_eq!(ws.overrides, serde_json::json!({"editor.tabSize":6}));
        let mut personal = Document::open(user.clone(), &user, Scope::User, None);
        let text = personal.edit("editor.tabSize", Some(5.into()))?;
        assert_eq!(text, source.replace(": 3,", ": 5,"));
        personal.save(&user, text)?;
        let effective = Document::open(project.clone(), &user, Scope::Workspace, None);
        assert_eq!(effective.values["editor.tabSize"], 6);
        assert_eq!(personal.values["editor.tabSize"], 5);
        let text = ws.edit("editor.tabSize", None)?;
        ws.save(&user, text)?;
        assert_eq!(ws.values["editor.tabSize"], 5);
        Ok(())
    }

    #[test]
    fn settings_invalid_and_conflicting_edits_are_not_written() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let user = dir.path().join("settings.json");
        let mut doc = Document::open(user.clone(), &user, Scope::User, None);
        let invalid = doc.edit("editor.tabSize", Some(0.into()))?;
        assert!(doc.save(&user, invalid).is_err());
        assert!(!user.exists());
        fs::write(&user, "// external change")?;
        assert!(doc.save(&user, "{}".into()).is_err());
        assert_eq!(fs::read_to_string(&user)?, "// external change");
        Ok(())
    }

    #[test]
    fn workspace_edits_preserve_unrelated_jsonc_and_check_the_entire_snapshot() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let user = dir.path().join("settings.json");
        let file = dir.path().join("project.code-workspace");
        let source = concat!(
            "\u{feff}",
            r#"{
          "folders": [{"path":"a","name":"// A"}, {"path":"b"}],
          "tasks":{"tasks":[{"label":"x \"}","settings":42}]},
          /* keep */ "se\u0074tings" : { // nested
            "[rust]": {"editor.tabSize": 8},
            "editor.tabSize":4, "update.mode":"none",
          },
          "launch": {"configurations": []}, // preserve
        }"#
        );
        fs::write(&user, r#"{"editor.insertSpaces":false,"update.mode":"manual"}"#)?;
        fs::write(&file, source)?;
        let mut ws = Document::open(file.clone(), &user, Scope::SavedWorkspace, None);
        assert_eq!(ws.values["editor.insertSpaces"], false);
        assert_eq!(ws.values["update.mode"], "manual");
        assert!(!ws.draft.contains("folders"));
        let text = ws.edit("editor.tabSize", Some(2.into()))?;
        ws.save(&user, text)?;
        let expected = source.replace("Size\":4", "Size\":2");
        assert_eq!(fs::read_to_string(&file)?, expected);
        let changed = expected.replace("preserve", "new comment");
        fs::write(&file, &changed)?;
        assert!(ws.save(&user, "{}".into()).is_err());
        assert_eq!(fs::read_to_string(&file)?, changed);
        Ok(())
    }

    #[test]
    fn missing_workspace_settings_can_be_added_but_ambiguous_documents_are_protected() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let user = dir.path().join("settings.json");
        let file = dir.path().join("project.code-workspace");
        fs::write(&file, "{\r\n    // roots\r\n    \"folders\": [],\r\n}")?;
        let mut ws = Document::open(file.clone(), &user, Scope::SavedWorkspace, None);
        assert!(!ws.dirty());
        ws.save(&user, "{\"editor.tabSize\": 5} // note".into())?;
        assert!(fs::read_to_string(&file)?.contains("// roots\r\n    \"folders\": [],"));
        let text = ws.edit("editor.tabSize", Some(7.into()))?;
        ws.save(&user, text)?;
        let mut ws = Document::open(file.clone(), &user, Scope::SavedWorkspace, None);
        assert_eq!(ws.values["editor.tabSize"], 7);
        ws.save(&user, "{}".into())?;
        let saved = fs::read_to_string(&file)?;
        assert_eq!(saved.matches("// note").count(), 1);
        assert_eq!(parse_jsonc_value(&saved)?, serde_json::json!({"folders":[], "settings":{}}));
        for invalid in [r#"{"folders":[],"settings":{},"settings":{}}"#, "{ // unfinished"] {
            fs::write(&file, invalid)?;
            let mut ws = Document::open(file.clone(), &user, Scope::SavedWorkspace, None);
            assert!(ws.error.is_some());
            assert!(ws.save(&user, "{}".into()).is_err());
            assert_eq!(fs::read_to_string(&file)?, invalid);
        }
        Ok(())
    }

    #[test]
    fn folder_reset_inherits_workspace_without_changing_user_or_global_policies() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let user = dir.path().join("settings.json");
        let file = dir.path().join("project.code-workspace");
        let folder = dir.path().join("api/.vscode/settings.json");
        fs::write(&user, r#"{"editor.tabSize":2,"update.mode":"none"}"#)?;
        fs::write(&file, r#"{"settings":{"editor.tabSize":3,"workbench.colorTheme":"Global"}}"#)?;
        let mut doc = Document::open(folder.clone(), &user, Scope::Folder, Some(&file));
        assert_eq!(doc.values["editor.tabSize"], 3);
        let text = r#"{"editor.tabSize":5, // keep
            "workbench.colorTheme":"Local", "update.mode":"manual", "window.zoomLevel":900}"#;
        doc.save(&user, text.into())?;
        assert_eq!(doc.values["editor.tabSize"], 5);
        assert_eq!(doc.values["workbench.colorTheme"], "Global");
        assert_eq!(doc.values["update.mode"], "none");
        let reset = doc.edit("editor.tabSize", None)?;
        doc.save(&user, reset)?;
        assert_eq!(doc.values["editor.tabSize"], 3);
        assert!(doc.save(&user, " ".repeat(1_048_577)).is_err());
        assert_eq!(fs::read_to_string(&folder)?, text.replace("\"editor.tabSize\":5,", ""));
        Ok(())
    }
}
