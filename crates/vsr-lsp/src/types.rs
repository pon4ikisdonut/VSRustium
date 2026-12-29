use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use vsr_core::{Diagnostic, DiagnosticSeverity, Position, Range, TextEdit};

/// Connection lifecycle status of an [`crate::LspClient`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LspStatus {
    Starting,
    Ready,
    ShuttingDown,
    Stopped,
    Failed,
}

/// LSP `TextDocumentSyncKind` advertised by a server during `initialize`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextDocumentSyncKind {
    None = 0,
    #[default]
    Full = 1,
    Incremental = 2,
}

impl TextDocumentSyncKind {
    /// Extracts `capabilities.textDocumentSync` (either a numeric kind or an options object).
    #[must_use]
    pub fn from_initialize_result(result: &Value) -> Self {
        let sync = result.get("capabilities").and_then(|c| c.get("textDocumentSync"));
        let raw = match sync {
            Some(Value::Number(n)) => n.as_u64(),
            Some(Value::Object(obj)) => obj.get("change").and_then(Value::as_u64),
            _ => None,
        };
        match raw {
            Some(0) => Self::None,
            Some(2) => Self::Incremental,
            _ => Self::Full,
        }
    }
}

/// Zero-based LSP document position (UTF-16 code unit offsets in LSP spec).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspPosition {
    pub line: u32,
    pub character: u32,
}

impl From<Position> for LspPosition {
    fn from(pos: Position) -> Self {
        Self {
            line: u32::try_from(pos.line).unwrap_or(u32::MAX),
            character: u32::try_from(pos.character).unwrap_or(u32::MAX),
        }
    }
}

impl From<LspPosition> for Position {
    fn from(pos: LspPosition) -> Self {
        Self::new(pos.line as usize, pos.character as usize)
    }
}

/// LSP document range `[start, end)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspRange {
    pub start: LspPosition,
    pub end: LspPosition,
}

impl From<Range> for LspRange {
    fn from(range: Range) -> Self {
        Self { start: LspPosition::from(range.start), end: LspPosition::from(range.end) }
    }
}

impl From<LspRange> for Range {
    fn from(range: LspRange) -> Self {
        Self::new(Position::from(range.start), Position::from(range.end))
    }
}

/// An LSP incremental text edit with UTF-16 code-unit positions.
///
/// Unlike `vsr_core::TextEdit` (which uses Unicode scalar `Position`),
/// this type uses `LspRange`/`LspPosition` with UTF-16 code-unit columns
/// as required by the LSP specification for `textDocument/didChange`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspTextEdit {
    pub range: LspRange,
    pub new_text: String,
}

impl LspTextEdit {
    /// Creates a new `LspTextEdit`.
    #[must_use]
    pub fn new(range: LspRange, new_text: impl Into<String>) -> Self {
        Self { range, new_text: new_text.into() }
    }

    /// Creates an insertion edit at `pos` (UTF-16 position).
    #[must_use]
    pub fn insert(pos: LspPosition, text: impl Into<String>) -> Self {
        Self::new(LspRange { start: pos, end: pos }, text)
    }

    /// Creates a deletion edit covering `range` (UTF-16 positions).
    #[must_use]
    pub fn delete(range: LspRange) -> Self {
        Self::new(range, String::new())
    }
}

/// LSP diagnostic item matching `textDocument/publishDiagnostics`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDiagnostic {
    pub range: LspRange,
    pub severity: Option<u8>,
    pub code: Option<Value>,
    pub source: Option<String>,
    pub message: String,
}

/// `textDocument/publishDiagnostics` notification payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishDiagnosticsParams {
    pub uri: String,
    pub diagnostics: Vec<LspDiagnostic>,
    pub version: Option<i64>,
}

/// Converts an LSP diagnostic into a [`vsr_core::Diagnostic`].
#[must_use]
pub fn lsp_diagnostic_to_core(diag: &LspDiagnostic) -> Diagnostic {
    let severity = match diag.severity {
        Some(1) => DiagnosticSeverity::Error,
        Some(2) => DiagnosticSeverity::Warning,
        Some(4) => DiagnosticSeverity::Hint,
        _ => DiagnosticSeverity::Information,
    };

    let mut out = Diagnostic::new(Range::from(diag.range), severity, diag.message.clone());
    if let Some(code) = &diag.code {
        let code_str = match code {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            other => other.to_string(),
        };
        out = out.with_code(code_str);
    }
    if let Some(source) = &diag.source {
        out = out.with_source(source.clone());
    }
    out
}

/// Parsed hover response from `textDocument/hover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspHover {
    pub contents: String,
    pub range: Option<Range>,
}

impl LspHover {
    /// Extracts displayable hover text from an LSP `Hover` JSON value.
    #[must_use]
    pub fn from_json(value: &Value) -> Option<Self> {
        if value.is_null() {
            return None;
        }
        let contents_val = value.get("contents")?;
        let contents = extract_markup_text(contents_val)?;
        let range = value
            .get("range")
            .and_then(|r| serde_json::from_value::<LspRange>(r.clone()).ok())
            .map(Range::from);
        Some(Self { contents, range })
    }
}

fn extract_markup_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Object(map) => map.get("value").and_then(Value::as_str).map(ToString::to_string),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().filter_map(extract_markup_text).collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("\n\n"))
            }
        }
        _ => None,
    }
}

/// Completion item returned from `textDocument/completion`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LspCompletionItem {
    pub label: String,
    pub kind: Option<u32>,
    pub detail: Option<String>,
    pub insert_text: Option<String>,
    pub sort_text: Option<String>,
}

impl LspCompletionItem {
    /// Parses either a `CompletionItem[]` or a `CompletionList { items: [...] }`.
    #[must_use]
    pub fn list_from_json(value: &Value) -> Vec<Self> {
        if value.is_null() {
            return Vec::new();
        }
        let array = value.as_array().or_else(|| value.get("items").and_then(Value::as_array));
        let Some(items) = array else {
            return Vec::new();
        };
        items.iter().filter_map(|item| serde_json::from_value::<Self>(item.clone()).ok()).collect()
    }
}

/// Location returned from `textDocument/definition`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspLocation {
    pub uri: String,
    pub range: Range,
}

impl LspLocation {
    /// Parses a `Location`, `Location[]`, or `LocationLink[]` JSON value.
    #[must_use]
    pub fn list_from_json(value: &Value) -> Vec<Self> {
        if value.is_null() {
            return Vec::new();
        }
        if let Some(arr) = value.as_array() {
            return arr.iter().filter_map(parse_single_location).collect();
        }
        parse_single_location(value).into_iter().collect()
    }
}

pub(crate) fn parse_single_location(value: &Value) -> Option<LspLocation> {
    if let (Some(uri), Some(range_val)) =
        (value.get("uri").and_then(Value::as_str), value.get("range"))
    {
        let range: LspRange = serde_json::from_value(range_val.clone()).ok()?;
        return Some(LspLocation { uri: uri.to_string(), range: Range::from(range) });
    }
    if let (Some(uri), Some(range_val)) = (
        value.get("targetUri").and_then(Value::as_str),
        value.get("targetSelectionRange").or_else(|| value.get("targetRange")),
    ) {
        let range: LspRange = serde_json::from_value(range_val.clone()).ok()?;
        return Some(LspLocation { uri: uri.to_string(), range: Range::from(range) });
    }
    None
}

/// Converts a [`vsr_core::Diagnostic`] into an LSP diagnostic JSON value (used in `codeAction`).
#[must_use]
pub fn core_diagnostic_to_lsp_json(diag: &Diagnostic) -> Value {
    let severity = match diag.severity {
        DiagnosticSeverity::Error => 1,
        DiagnosticSeverity::Warning => 2,
        DiagnosticSeverity::Information => 3,
        DiagnosticSeverity::Hint => 4,
    };
    let mut obj = json!({
        "range": LspRange::from(diag.range),
        "severity": severity,
        "message": diag.message,
    });
    if let Some(code) = &diag.code {
        obj["code"] = Value::String(code.clone());
    }
    if let Some(source) = &diag.source {
        obj["source"] = Value::String(source.clone());
    }
    obj
}

/// Normalizes hover markdown/plaintext for crisp UI tooltip rendering.
#[must_use]
pub fn extract_hover_text(hover: &LspHover) -> String {
    let normalized = hover.contents.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = Vec::new();
    let mut blank_run = 0usize;
    for raw in normalized.lines() {
        let trimmed = raw.trim_end();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !lines.is_empty() {
                lines.push(String::new());
            }
        } else {
            blank_run = 0;
            lines.push(trimmed.to_string());
        }
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

/// Converts an LSP `TextEdit` JSON value into a [`vsr_core::TextEdit`].
#[must_use]
pub fn parse_lsp_text_edit(value: &Value) -> Option<TextEdit> {
    let range: LspRange = serde_json::from_value(value.get("range")?.clone()).ok()?;
    let new_text = value.get("newText")?.as_str()?.to_string();
    Some(TextEdit::new(Range::from(range), new_text))
}

/// Parses an LSP `TextEdit[]` JSON response into `Vec<vsr_core::TextEdit>`.
#[must_use]
pub fn parse_lsp_text_edits(value: &Value) -> Vec<TextEdit> {
    value
        .as_array()
        .map(|arr| arr.iter().filter_map(parse_lsp_text_edit).collect())
        .unwrap_or_default()
}

/// Parameter metadata inside [`LspSignatureInfo`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspParameterInfo {
    pub label: String,
    pub documentation: Option<String>,
}

/// Signature entry returned by `textDocument/signatureHelp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspSignatureInfo {
    pub label: String,
    pub documentation: Option<String>,
    pub parameters: Vec<LspParameterInfo>,
    pub active_parameter: Option<usize>,
}

/// Parsed response from `textDocument/signatureHelp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspSignatureHelp {
    pub signatures: Vec<LspSignatureInfo>,
    pub active_signature: usize,
    pub active_parameter: usize,
}

impl LspSignatureHelp {
    /// Parses a `SignatureHelp` JSON payload.
    #[must_use]
    pub fn from_json(value: &Value) -> Option<Self> {
        if value.is_null() {
            return None;
        }
        let sig_arr = value.get("signatures")?.as_array()?;
        let mut signatures = Vec::with_capacity(sig_arr.len());
        for sig in sig_arr {
            let label = sig.get("label")?.as_str()?.to_string();
            let documentation = sig.get("documentation").and_then(extract_markup_text);
            // Parameter offsets count UTF-16 code units, even with UTF-8 documents.
            let offsets = std::cell::OnceCell::<Vec<u16>>::new();
            let parameters = sig
                .get("parameters")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|p| {
                            let param_label = match p.get("label")? {
                                Value::String(s) => s.clone(),
                                Value::Array(pair) => {
                                    let start = usize::try_from(pair.first()?.as_u64()?).ok()?;
                                    let end = usize::try_from(pair.get(1)?.as_u64()?).ok()?;
                                    offsets
                                        .get_or_init(|| label.encode_utf16().collect())
                                        .get(start..end)
                                        .and_then(|s| String::from_utf16(s).ok())
                                        .unwrap_or_else(|| format!("{start}:{end}"))
                                }
                                _ => return None,
                            };
                            Some(LspParameterInfo {
                                label: param_label,
                                documentation: p.get("documentation").and_then(extract_markup_text),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let active_parameter = sig
                .get("activeParameter")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok());
            signatures.push(LspSignatureInfo {
                label,
                documentation,
                parameters,
                active_parameter,
            });
        }
        let active_signature = value
            .get("activeSignature")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0);
        let active_parameter = value
            .get("activeParameter")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0);
        Some(Self { signatures, active_signature, active_parameter })
    }
}

/// Multi-file workspace edit returned by `textDocument/rename` or `textDocument/codeAction`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspWorkspaceEdit {
    pub changes: HashMap<String, Vec<TextEdit>>,
}

impl LspWorkspaceEdit {
    /// Parses a `WorkspaceEdit` JSON value (supporting both `changes` and `documentChanges`).
    #[must_use]
    pub fn from_json(value: &Value) -> Option<Self> {
        if value.is_null() {
            return None;
        }
        let mut changes: HashMap<String, Vec<TextEdit>> = HashMap::new();
        if let Some(map) = value.get("changes").and_then(Value::as_object) {
            for (uri, edits_val) in map {
                let edits = parse_lsp_text_edits(edits_val);
                if !edits.is_empty() {
                    changes.entry(uri.clone()).or_default().extend(edits);
                }
            }
        }
        if let Some(doc_changes) = value.get("documentChanges").and_then(Value::as_array) {
            for entry in doc_changes {
                let Some(uri) =
                    entry.get("textDocument").and_then(|td| td.get("uri")).and_then(Value::as_str)
                else {
                    continue;
                };
                if let Some(edits_val) = entry.get("edits") {
                    let edits = parse_lsp_text_edits(edits_val);
                    if !edits.is_empty() {
                        changes.entry(uri.to_string()).or_default().extend(edits);
                    }
                }
            }
        }
        Some(Self { changes })
    }
}

/// Code action returned by `textDocument/codeAction`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LspCodeAction {
    pub title: String,
    pub kind: Option<String>,
    pub is_preferred: bool,
    pub edit: Option<LspWorkspaceEdit>,
    pub command: Option<Value>,
}

impl LspCodeAction {
    /// Parses `(Command | CodeAction)[]` from `textDocument/codeAction`.
    #[must_use]
    pub fn list_from_json(value: &Value) -> Vec<Self> {
        let Some(arr) = value.as_array() else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|item| {
                let title = item.get("title")?.as_str()?.to_string();
                let is_command = item.get("arguments").is_some()
                    && item.get("kind").is_none()
                    && item.get("edit").is_none();
                if is_command {
                    Some(Self {
                        title,
                        kind: None,
                        is_preferred: false,
                        edit: None,
                        command: Some(item.clone()),
                    })
                } else {
                    Some(Self {
                        title,
                        kind: item.get("kind").and_then(Value::as_str).map(ToString::to_string),
                        is_preferred: item
                            .get("isPreferred")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        edit: item.get("edit").and_then(LspWorkspaceEdit::from_json),
                        command: item.get("command").cloned(),
                    })
                }
            })
            .collect()
    }
}

/// Document symbol returned by `textDocument/documentSymbol` (hierarchical or flattened).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDocumentSymbol {
    pub name: String,
    pub detail: Option<String>,
    pub kind: u32,
    pub range: Range,
    pub selection_range: Range,
    pub children: Vec<LspDocumentSymbol>,
}

impl LspDocumentSymbol {
    /// Parses either `DocumentSymbol[]` or `SymbolInformation[]`.
    #[must_use]
    pub fn list_from_json(value: &Value) -> Vec<Self> {
        let Some(arr) = value.as_array() else {
            return Vec::new();
        };
        arr.iter().filter_map(Self::from_json_entry).collect()
    }

    fn from_json_entry(item: &Value) -> Option<Self> {
        let name = item.get("name")?.as_str()?.to_string();
        let kind = u32::try_from(item.get("kind")?.as_u64()?).ok()?;
        let detail = item.get("detail").and_then(Value::as_str).map(ToString::to_string);

        // Hierarchical DocumentSymbol has `range` + `selectionRange`.
        if let Some(range_val) = item.get("range") {
            let range = Range::from(serde_json::from_value::<LspRange>(range_val.clone()).ok()?);
            let selection_range = item
                .get("selectionRange")
                .and_then(|v| serde_json::from_value::<LspRange>(v.clone()).ok())
                .map_or(range, Range::from);
            let children = item
                .get("children")
                .and_then(Value::as_array)
                .map(|c| c.iter().filter_map(Self::from_json_entry).collect())
                .unwrap_or_default();
            return Some(Self { name, detail, kind, range, selection_range, children });
        }

        // Flat SymbolInformation has `location.range`.
        let loc_range = item.get("location")?.get("range")?;
        let range = Range::from(serde_json::from_value::<LspRange>(loc_range.clone()).ok()?);
        Some(Self { name, detail, kind, range, selection_range: range, children: Vec::new() })
    }
}

/// Outcome returned by [`crate::LspClient::shutdown`] / [`crate::LspClient::shutdown_with_timeout`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShutdownOutcome {
    /// Server exited cleanly on its own after `shutdown` + `exit` + stdin EOF.
    ExitedGracefully { exit_code: Option<i32> },
    /// Graceful wait timed out; the server was force-killed and reaped.
    KilledAfterTimeout { exit_code: Option<i32> },
    /// Server had already exited before shutdown completed.
    AlreadyExited,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn converts_lsp_diagnostic_to_core() {
        let lsp = LspDiagnostic {
            range: LspRange {
                start: LspPosition { line: 4, character: 2 },
                end: LspPosition { line: 4, character: 10 },
            },
            severity: Some(1),
            code: Some(json!("E0308")),
            source: Some("rustc".to_string()),
            message: "mismatched types".to_string(),
        };
        let core = lsp_diagnostic_to_core(&lsp);
        assert_eq!(core.severity, DiagnosticSeverity::Error);
        assert_eq!(core.range.start, Position::new(4, 2));
        assert_eq!(core.range.end, Position::new(4, 10));
        assert_eq!(core.code.as_deref(), Some("E0308"));
        assert_eq!(core.source.as_deref(), Some("rustc"));
        assert_eq!(core.message, "mismatched types");
    }

    #[test]
    fn parses_hover_completion_and_definition_variants() {
        let hover = LspHover::from_json(&json!({
            "contents": { "kind": "markdown", "value": "fn main()" }
        }))
        .expect("hover");
        assert_eq!(hover.contents, "fn main()");

        let items = LspCompletionItem::list_from_json(&json!({
            "isIncomplete": false,
            "items": [{ "label": "println!", "kind": 15, "detail": "macro" }]
        }));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "println!");

        let locs = LspLocation::list_from_json(&json!([{
            "targetUri": "file:///tmp/a.rs",
            "targetSelectionRange": {
                "start": { "line": 1, "character": 3 },
                "end": { "line": 1, "character": 7 }
            }
        }]));
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].uri, "file:///tmp/a.rs");
        assert_eq!(locs[0].range.start, Position::new(1, 3));
    }

    #[test]
    fn detects_sync_kind_and_normalizes_hover_and_phase2_types() {
        assert_eq!(
            TextDocumentSyncKind::from_initialize_result(&json!({
                "capabilities": { "textDocumentSync": 2 }
            })),
            TextDocumentSyncKind::Incremental
        );
        assert_eq!(
            TextDocumentSyncKind::from_initialize_result(&json!({
                "capabilities": { "textDocumentSync": { "change": 1, "openClose": true } }
            })),
            TextDocumentSyncKind::Full
        );
        assert_eq!(
            TextDocumentSyncKind::from_initialize_result(&json!({
                "capabilities": { "textDocumentSync": 0 }
            })),
            TextDocumentSyncKind::None
        );

        let hover = LspHover {
            contents: "  ```rust\r\nfn foo()   \r\n```\r\n\r\n\r\nDocs line.   \r\n\r\n".into(),
            range: None,
        };
        assert_eq!(extract_hover_text(&hover), "  ```rust\nfn foo()\n```\n\nDocs line.");

        let sig = LspSignatureHelp::from_json(&json!({
            "activeSignature": 0,
            "activeParameter": 1,
            "signatures": [{
                "label": "fn add(a: i32, b: i32)",
                "parameters": [{ "label": "a: i32" }, { "label": [15, 21] }]
            }]
        }))
        .expect("sig help");
        assert_eq!(sig.active_parameter, 1);
        assert_eq!(sig.signatures[0].parameters[1].label, "b: i32");

        let edit = LspWorkspaceEdit::from_json(&json!({
            "documentChanges": [{
                "textDocument": { "uri": "file:///tmp/a.rs", "version": 1 },
                "edits": [{
                    "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 3 } },
                    "newText": "bar"
                }]
            }]
        }))
        .expect("workspace edit");
        assert_eq!(edit.changes["file:///tmp/a.rs"][0].new_text, "bar");

        let syms = LspDocumentSymbol::list_from_json(&json!([{
            "name": "main",
            "kind": 12,
            "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 2, "character": 1 } },
            "selectionRange": { "start": { "line": 0, "character": 3 }, "end": { "line": 0, "character": 7 } },
            "children": []
        }]));
        assert_eq!(syms.len(), 1);
        assert_eq!(syms[0].name, "main");
    }

    #[test]
    fn parameter_ranges_count_utf16_even_after_supplementary_characters() {
        let help = LspSignatureHelp::from_json(&json!({
            "signatures": [{
                "label": "f(🔥, имя)",
                "parameters": [{"label": [2, 4]}, {"label": [6, 9]}]
            }]
        }))
        .expect("signature");
        let params = &help.signatures[0].parameters;
        assert_eq!(params[0].label, "🔥");
        assert_eq!(params[1].label, "имя");
    }

    #[test]
    fn lsp_text_edit_constructs_with_utf16_positions() {
        let edit = LspTextEdit::new(
            LspRange {
                start: LspPosition { line: 0, character: 5 },
                end: LspPosition { line: 0, character: 8 },
            },
            "X",
        );
        assert_eq!(edit.range.start.line, 0);
        assert_eq!(edit.range.start.character, 5);
        assert_eq!(edit.range.end.line, 0);
        assert_eq!(edit.range.end.character, 8);
        assert_eq!(edit.new_text, "X");
    }

    #[test]
    fn lsp_text_edit_insert_and_delete() {
        let insert = LspTextEdit::insert(LspPosition { line: 1, character: 2 }, "hello");
        assert_eq!(insert.range.start, insert.range.end);
        assert_eq!(insert.new_text, "hello");

        let range = LspRange {
            start: LspPosition { line: 0, character: 0 },
            end: LspPosition { line: 0, character: 5 },
        };
        let delete = LspTextEdit::delete(range);
        assert_eq!(delete.range, range);
        assert_eq!(delete.new_text, "");
    }

    #[test]
    fn lsp_text_edit_serializes_to_json() {
        let edit = LspTextEdit::new(
            LspRange {
                start: LspPosition { line: 0, character: 1 },
                end: LspPosition { line: 0, character: 3 },
            },
            "ab",
        );
        let json = serde_json::to_value(&edit).unwrap();
        assert_eq!(json["range"]["start"]["line"], 0);
        assert_eq!(json["range"]["start"]["character"], 1);
        assert_eq!(json["range"]["end"]["character"], 3);
        assert_eq!(json["new_text"], "ab");
    }
}
