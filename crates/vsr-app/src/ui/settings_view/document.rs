//! Keep the editable layer separate from the resolved settings used by the editor.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use anyhow::{ensure, Result};
use serde_json::Value;
use vsr_config::{parse_jsonc_value, Settings, SettingsPatch};

#[derive(Default, Clone)]
pub(super) struct Document {
    pub path: PathBuf,
    pub source: String,
    pub draft: String,
    pub values: Value,
    pub overrides: Value,
    pub error: Option<String>,
    pub raw: bool,
}

impl Document {
    pub fn open(path: PathBuf, user: &Path) -> Self {
        let mut doc = Self { path, ..Self::default() };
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
        self.source = match fs::read_to_string(&self.path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
            result => result?,
        };
        self.draft = self.source.clone();
        if self.draft.trim().is_empty() {
            self.draft = "{}\n".into();
        }
        let settings = self.resolved(user, &self.source)?;
        self.values = serde_json::to_value(settings)?;
        self.overrides = parse_jsonc_value(&self.source)?;
        Ok(())
    }

    fn resolved(&self, user: &Path, text: &str) -> Result<Settings> {
        let mut base =
            if self.path == user { Settings::default() } else { Settings::load_from_file(user)? };
        base.apply_patch(SettingsPatch::from_jsonc(text)?)?;
        Ok(base)
    }

    pub fn save(
        &mut self,
        user: &Path,
        workspace: Option<&Path>,
        text: String,
    ) -> Result<Settings> {
        let mut settings = self.resolved(user, &text)?;
        let values = serde_json::to_value(&settings)?;
        let overrides = parse_jsonc_value(&text)?;
        if self.path == user {
            if let Some(path) = workspace {
                settings.merge_from_file(path)?;
            }
        }
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        vsr_workspace::read_modify_write_locked(&self.path, |bytes| {
            if bytes != self.source.as_bytes() {
                return Err(
                    io::Error::other("Settings changed on disk. Reload before saving.").into()
                );
            }
            Ok(text.as_bytes().to_vec())
        })?;
        self.values = values;
        self.overrides = overrides;
        self.draft = text.clone();
        self.source = text;
        self.error = None;
        Ok(settings)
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
                let newline = if text[start..].starts_with('\n') { "" } else { "\n" };
                text.insert_str(start, &format!("\n    \"{key}\": {value}{comma}{newline}"));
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
                b'{' if root => root = false,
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
        let mut ws = Document::open(project.clone(), &user);
        assert_eq!(ws.values["editor.tabSize"], 3);
        let text = ws.edit("editor.tabSize", Some(6.into()))?;
        ws.save(&user, Some(&project), text)?;
        assert_eq!(ws.overrides, serde_json::json!({"editor.tabSize":6}));
        let mut personal = Document::open(user.clone(), &user);
        let text = personal.edit("editor.tabSize", Some(5.into()))?;
        assert_eq!(text, source.replace(": 3,", ": 5,"));
        let effective = personal.save(&user, Some(&project), text)?;
        assert_eq!(effective.editor_tab_size, 6);
        assert_eq!(personal.values["editor.tabSize"], 5);
        let text = ws.edit("editor.tabSize", None)?;
        assert_eq!(ws.save(&user, Some(&project), text)?.editor_tab_size, 5);
        Ok(())
    }

    #[test]
    fn settings_invalid_and_conflicting_edits_are_not_written() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let user = dir.path().join("settings.json");
        let mut doc = Document::open(user.clone(), &user);
        let invalid = doc.edit("editor.tabSize", Some(0.into()))?;
        assert!(doc.save(&user, None, invalid).is_err());
        assert!(!user.exists());
        fs::write(&user, "// external change")?;
        assert!(doc.save(&user, None, "{}".into()).is_err());
        assert_eq!(fs::read_to_string(&user)?, "// external change");
        Ok(())
    }
}
