use serde::{Deserialize, Serialize};
use serde_json::Value;
use vsr_core::{Diagnostic, DiagnosticSeverity, Position, Range};

/// Connection lifecycle status of an [`crate::LspClient`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LspStatus {
    Starting,
    Ready,
    ShuttingDown,
    Stopped,
    Failed,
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

fn parse_single_location(value: &Value) -> Option<LspLocation> {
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
}
