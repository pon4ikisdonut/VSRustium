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
    /// Occurrence order in the snippet body, including coincident empty stops.
    pub source_order: usize,
    /// Exclusive source-order bound of this stop and its nested stops.
    pub source_order_end: usize,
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
    let mut defaults = BTreeMap::new();
    let mut template = Template::default();
    parse_template(body, ctx, &mut template, &mut defaults, 0);
    let mut rendered = RenderedSnippet::default();
    render_template(&template, &defaults, &mut rendered, &mut Vec::new());
    let RenderedSnippet { text, mut tabstops, .. } = rendered;
    tabstops.sort_by_key(|ts| if ts.index == 0 { (1, 0) } else { (0, ts.index) });
    ExpandedSnippet { text, tabstops }
}

const MAX_NESTING: usize = 32;
const MAX_TABSTOPS: usize = 4096;

#[derive(Default)]
struct Template {
    text: String,
    fields: Vec<(usize, usize)>,
}

fn parse_template(
    body: &str,
    ctx: &SnippetContext,
    template: &mut Template,
    defaults: &mut BTreeMap<usize, Template>,
    depth: usize,
) {
    if depth >= MAX_NESTING {
        template.text.push_str(body);
        return;
    }

    let mut chars = body.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(&next) = chars.peek() {
                if matches!(next, '$' | '}' | '\\') {
                    let _ = chars.next();
                    template.text.push(next);
                    continue;
                }
            }
            template.text.push('\\');
            continue;
        }

        if ch != '$' {
            template.text.push(ch);
            continue;
        }

        match chars.peek().copied() {
            Some('{') => {
                let _ = chars.next();
                let Some(inner) = read_braced(&mut chars) else {
                    template.text.push_str("${");
                    continue;
                };
                expand_braced(&inner, ctx, template, defaults, depth + 1);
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
                    template.fields.push((index, template.text.len()));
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
                    template.text.push_str(&val);
                } else {
                    template.text.push('$');
                    template.text.push_str(&name);
                }
            }
            _ => {
                template.text.push('$');
            }
        }
    }
}

#[derive(Default)]
struct RenderedSnippet {
    text: String,
    tabstops: Vec<SnippetTabstop>,
    char_offset: usize,
}

impl RenderedSnippet {
    fn push(&mut self, text: &str) {
        self.text.push_str(text);
        self.char_offset += text.chars().count();
    }
}

/// Resolve all defaults before rendering, including defaults after their first
/// reference. Parent stops are recorded before their contained stops.
fn render_template(
    template: &Template,
    defaults: &BTreeMap<usize, Template>,
    out: &mut RenderedSnippet,
    ancestors: &mut Vec<usize>,
) {
    let mut previous_byte = 0;
    for &(index, byte) in &template.fields {
        out.push(&template.text[previous_byte..byte]);
        previous_byte = byte;
        if ancestors.contains(&index) || out.tabstops.len() >= MAX_TABSTOPS {
            continue;
        }
        let source_order = out.tabstops.len();
        let start_byte = out.text.len();
        let start_char = out.char_offset;
        out.tabstops.push(SnippetTabstop {
            index,
            source_order,
            source_order_end: source_order + 1,
            start_byte,
            end_byte: start_byte,
            start_char,
            end_char: start_char,
            default_text: String::new(),
        });
        if let Some(default) = defaults.get(&index) {
            if ancestors.len() < MAX_NESTING {
                ancestors.push(index);
                render_template(default, defaults, out, ancestors);
                ancestors.pop();
            }
        }
        let source_order_end = out.tabstops.len();
        let stop = &mut out.tabstops[source_order];
        stop.source_order_end = source_order_end;
        stop.end_byte = out.text.len();
        stop.end_char = out.char_offset;
        stop.default_text = out.text[start_byte..stop.end_byte].to_owned();
    }
    out.push(&template.text[previous_byte..]);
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
    template: &mut Template,
    defaults: &mut BTreeMap<usize, Template>,
    depth: usize,
) {
    let (head, fallback) = match inner.split_once(':') {
        Some((h, f)) => (h, Some(f)),
        None => (inner, None),
    };

    if let Ok(index) = head.parse::<usize>() {
        if let Some(value) = fallback {
            if let std::collections::btree_map::Entry::Vacant(entry) = defaults.entry(index) {
                // Reserve the first explicit default before parsing its children.
                entry.insert(Template::default());
                let mut default = Template::default();
                parse_template(value, ctx, &mut default, defaults, depth);
                defaults.insert(index, default);
            }
        }
        template.fields.push((index, template.text.len()));
        return;
    }

    match (ctx.resolve_var(head), fallback) {
        (Some(value), _) if !value.is_empty() => template.text.push_str(&value),
        (_, Some(fallback)) => parse_template(fallback, ctx, template, defaults, depth),
        (Some(_), None) => {}
        (None, None) => {
            template.text.push_str("${");
            template.text.push_str(inner);
            template.text.push('}');
        }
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
    let mut paths = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| VsrError::io_path(dir, e))?;
    paths.sort_unstable();
    for path in paths {
        let is_snippet_file = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| matches!(ext, "json" | "code-snippets"));
        if !is_snippet_file || !path.is_file() {
            continue;
        }
        let raw = std::fs::read_to_string(&path).map_err(|e| VsrError::io_path(&path, e))?;
        let map = load_snippets_from_json(&raw)?;
        all.extend(map);
    }

    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_default_and_empty_variable_fallback_keep_tabstops() {
        let ctx = SnippetContext::from_file(None, 3, "");
        let expanded =
            expand_snippet("é${1:a${2:🦀}} $2 ${TM_FILENAME:${3:$TM_LINE_NUMBER}}", &ctx);
        assert_eq!(expanded.text, "éa🦀 🦀 3");
        let stops: Vec<_> = expanded
            .tabstops
            .iter()
            .map(|stop| {
                (
                    stop.index,
                    stop.start_char,
                    stop.end_char,
                    &expanded.text[stop.start_byte..stop.end_byte],
                )
            })
            .collect();
        assert_eq!(stops, [(1, 1, 3, "a🦀"), (2, 2, 3, "🦀"), (2, 4, 5, "🦀"), (3, 6, 7, "3")]);
    }

    #[test]
    fn recursive_default_does_not_reenter_itself() {
        let expanded = expand_snippet("${1:a${2:b$1}}", &SnippetContext::default());
        assert_eq!(expanded.text, "ab");
        assert_eq!(expanded.tabstops.len(), 2);
    }

    #[test]
    fn snippet_files_load_in_order_and_ignore_directories() {
        let folder = tempfile::tempdir().expect("valid snippet fixture");
        let dir = folder.path();
        std::fs::write(dir.join("z.code-snippets"), r#"{"same":{"prefix":"x","body":"last"}}"#)
            .expect("valid snippet fixture");
        std::fs::create_dir(dir.join("m.json")).expect("valid snippet fixture");
        std::fs::write(dir.join("a.json"), r#"{"same":{"prefix":"x","body":"first"}}"#)
            .expect("valid snippet fixture");
        assert_eq!(
            load_snippets_dir(dir).expect("valid snippet fixture")["same"].body.as_text(),
            "last"
        );
    }

    #[test]
    fn repeated_indices_use_first_explicit_default_and_report_exact_offsets() {
        let ctx = SnippetContext::from_file(None, 1, "🦀");
        let expanded = expand_snippet("é$1$0${1:$CLIPBOARD}${1:ignored}${1}", &ctx);
        assert_eq!(expanded.text, "é🦀🦀🦀🦀");
        for (i, stop) in expanded.tabstops[..4].iter().enumerate() {
            assert_eq!(stop.index, 1);
            assert_eq!((stop.start_char, stop.end_char), (1 + i, 2 + i));
            assert_eq!(&expanded.text[stop.start_byte..stop.end_byte], "🦀");
        }
        let final_stop = &expanded.tabstops[4];
        assert_eq!((final_stop.index, final_stop.start_char, final_stop.source_order), (0, 2, 1));
    }
}
