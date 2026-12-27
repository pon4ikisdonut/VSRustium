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

/// Runtime variable values used when expanding VS Code snippet placeholders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnippetContext {
    pub tm_filename: String,
    pub tm_filename_base: String,
    pub tm_filepath: String,
    /// One-based line number (`$TM_LINE_NUMBER`).
    pub tm_line_number: usize,
    pub clipboard: String,
}

impl SnippetContext {
    /// Builds a snippet context from an optional file path, 1-based line number, and clipboard.
    #[must_use]
    pub fn from_file(
        path: Option<&Path>,
        line_number: usize,
        clipboard: impl Into<String>,
    ) -> Self {
        let (tm_filename, tm_filename_base, tm_filepath) = match path {
            Some(p) => (
                p.file_name().and_then(|s| s.to_str()).unwrap_or_default().to_owned(),
                p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned(),
                p.to_string_lossy().into_owned(),
            ),
            None => (String::new(), String::new(), String::new()),
        };
        Self {
            tm_filename,
            tm_filename_base,
            tm_filepath,
            tm_line_number: line_number.max(1),
            clipboard: clipboard.into(),
        }
    }

    fn resolve_var(&self, name: &str) -> Option<String> {
        match name {
            "TM_FILENAME" => Some(self.tm_filename.clone()),
            "TM_FILENAME_BASE" => Some(self.tm_filename_base.clone()),
            "TM_FILEPATH" => Some(self.tm_filepath.clone()),
            "TM_LINE_NUMBER" => Some(self.tm_line_number.to_string()),
            "TM_LINE_INDEX" => Some(self.tm_line_number.saturating_sub(1).to_string()),
            "CLIPBOARD" => Some(self.clipboard.clone()),
            _ => None,
        }
    }
}

/// A single tabstop range inside an [`ExpandedSnippet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetTabstop {
    /// Tabstop index (`1`, `2`, ..., with final cursor `$0` sorted last).
    pub index: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_char: usize,
    pub end_char: usize,
    pub default_text: String,
}

/// Result of expanding a VS Code snippet body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedSnippet {
    pub text: String,
    /// Tabstops ordered by VS Code navigation order (`1, 2, ..., 0`).
    pub tabstops: Vec<SnippetTabstop>,
}

/// Expands VS Code snippet syntax (`$0`, `$1`, `${1:default}`, `$TM_FILENAME`,
/// `$TM_FILENAME_BASE`, `$TM_FILEPATH`, `$TM_LINE_NUMBER`, `$CLIPBOARD`, `\$` escapes)
/// and returns the rendered text along with ordered tabstop byte/char ranges.
#[must_use]
pub fn expand_snippet(body: &str, ctx: &SnippetContext) -> ExpandedSnippet {
    let mut out = String::with_capacity(body.len());
    let mut char_len = 0usize;
    let mut tabstops = Vec::new();
    let mut chars = body.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(&next) = chars.peek() {
                if matches!(next, '$' | '}' | '\\') {
                    let _ = chars.next();
                    out.push(next);
                    char_len += 1;
                    continue;
                }
            }
            out.push('\\');
            char_len += 1;
            continue;
        }

        if ch != '$' {
            out.push(ch);
            char_len += 1;
            continue;
        }

        match chars.peek().copied() {
            Some('{') => {
                let _ = chars.next();
                let Some(inner) = read_braced(&mut chars) else {
                    out.push_str("${");
                    char_len += 2;
                    continue;
                };
                expand_braced(&inner, ctx, &mut out, &mut char_len, &mut tabstops);
            }
            Some(d) if d.is_ascii_digit() => {
                let mut num = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_ascii_digit() {
                        num.push(c);
                        let _ = chars.next();
                    } else {
                        break;
                    }
                }
                if let Ok(index) = num.parse::<usize>() {
                    let byte = out.len();
                    tabstops.push(SnippetTabstop {
                        index,
                        start_byte: byte,
                        end_byte: byte,
                        start_char: char_len,
                        end_char: char_len,
                        default_text: String::new(),
                    });
                }
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                let mut name = String::new();
                while let Some(&nc) = chars.peek() {
                    if nc.is_ascii_alphanumeric() || nc == '_' {
                        name.push(nc);
                        let _ = chars.next();
                    } else {
                        break;
                    }
                }
                if let Some(val) = ctx.resolve_var(&name) {
                    char_len += val.chars().count();
                    out.push_str(&val);
                } else {
                    out.push('$');
                    out.push_str(&name);
                    char_len += 1 + name.chars().count();
                }
            }
            _ => {
                out.push('$');
                char_len += 1;
            }
        }
    }

    tabstops.sort_by_key(|ts| if ts.index == 0 { (1, 0) } else { (0, ts.index) });
    ExpandedSnippet { text: out, tabstops }
}

fn read_braced(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    let mut depth = 1usize;
    let mut buf = String::new();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                buf.push('\\');
                buf.push(next);
            }
            continue;
        }
        if c == '{' {
            depth += 1;
            buf.push(c);
        } else if c == '}' {
            depth -= 1;
            if depth == 0 {
                return Some(buf);
            }
            buf.push(c);
        } else {
            buf.push(c);
        }
    }
    None
}

fn expand_braced(
    inner: &str,
    ctx: &SnippetContext,
    out: &mut String,
    char_len: &mut usize,
    tabstops: &mut Vec<SnippetTabstop>,
) {
    let (head, fallback) = match inner.split_once(':') {
        Some((h, f)) => (h, Some(f)),
        None => (inner, None),
    };

    if let Ok(index) = head.parse::<usize>() {
        let default_text = fallback.map(|f| expand_snippet(f, ctx).text).unwrap_or_default();
        let start_byte = out.len();
        let start_char = *char_len;
        let default_chars = default_text.chars().count();
        out.push_str(&default_text);
        *char_len += default_chars;
        tabstops.push(SnippetTabstop {
            index,
            start_byte,
            end_byte: out.len(),
            start_char,
            end_char: *char_len,
            default_text,
        });
        return;
    }

    if let Some(val) = ctx.resolve_var(head) {
        let text =
            if val.is_empty() { fallback.map(str::to_owned).unwrap_or_default() } else { val };
        *char_len += text.chars().count();
        out.push_str(&text);
    } else if let Some(f) = fallback {
        let text = expand_snippet(f, ctx).text;
        *char_len += text.chars().count();
        out.push_str(&text);
    } else {
        let literal = format!("${{{inner}}}");
        *char_len += literal.chars().count();
        out.push_str(&literal);
    }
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
