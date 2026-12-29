//! Editing one scope must preserve all surrounding JSONC, especially workspace folders and tasks.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use crate::folder_settings::{
    apply_workspace, read_folder, read_workspace, validate_folder_size, validate_workspace_size,
    Scope,
};
use crate::jsonc::{member_range, top_level_tokens};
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

    fn read_source(&self) -> Result<String> {
        match self.scope {
            Scope::Folder | Scope::Workspace => read_folder(&self.path),
            Scope::SavedWorkspace => read_workspace(&self.path),
            Scope::User => match vsr_config::read_config(&self.path) {
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(String::new()),
                result => Ok(result?),
            },
        }
    }

    fn load(&mut self, user: &Path) -> Result<()> {
        let source = self.read_source()?;
        self.source = if self.scope == Scope::SavedWorkspace {
            let value = parse_jsonc_value(&source)?;
            ensure!(value.is_object(), "Expected an object in the workspace file");
            let layer = match member_range(&source, "settings")? {
                Some(span) => source[span].to_owned(),
                None => String::new(),
            };
            self.outer = Some(source);
            layer
        } else {
            source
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
        if self.scope == Scope::User {
            ensure!(text.len() as u64 <= super::sync::PROFILE_LIMIT, "User settings exceed 1 MiB.");
        } else {
            validate_folder_size(&text)?;
        }
        let overrides = parse_jsonc_value(&text)?;
        let values = serde_json::to_value(self.resolved(user, &overrides)?)?;
        let (outer, text) = if self.scope == Scope::SavedWorkspace {
            let original = self.outer.as_deref().context("Reload a valid workspace first")?;
            let outer = replace_settings(original, &text, &overrides)?;
            validate_workspace_size(&outer)?;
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
        let write = vsr_workspace::EditorWrite::try_begin(&self.path)?;
        ensure!(
            &self.read_source()? == self.outer.as_ref().unwrap_or(&self.source),
            "Settings changed on disk. Reload before saving."
        );
        write.commit(outer.as_ref().unwrap_or(&text).as_bytes())?;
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oversized_user_settings_are_neither_loaded_nor_saved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.json");
        let mut doc = Document::open(path.clone(), &path, Scope::User, None);
        let text = format!("{{}}{}", " ".repeat(vsr_config::MAX_CONFIG_BYTES as usize));
        assert!(doc.save(&path, text.clone()).is_err());
        assert!(!path.exists());
        fs::write(&path, text)?;
        let doc = Document::open(path.clone(), &path, Scope::User, None);
        assert!(doc.error.is_some());
        assert!(doc.draft.is_empty());
        Ok(())
    }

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
