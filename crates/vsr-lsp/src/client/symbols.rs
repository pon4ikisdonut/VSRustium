//! Static workspace/symbol. We do not advertise workspace.symbol.resolveSupport,
//! so both WorkspaceSymbol and SymbolInformation must carry complete locations.
use super::{json, LspClient, LspError, LspLocation, LspRange, LspStatus, Value};
use serde::Deserialize;
use std::time::Duration;
use tokio::sync::oneshot;

pub const MAX_QUERY: usize = 128;
const MAX_ENTRIES: usize = 1024;
const MAX_BYTES: usize = 512 * 1024;

pub(super) fn provider(caps: &Value) -> bool {
    match caps.pointer("/capabilities/workspaceSymbolProvider") {
        Some(Value::Bool(true)) => true,
        Some(Value::Object(options)) => {
            options.get("resolveProvider").is_none_or(Value::is_boolean)
                && !options.contains_key("documentSelector")
        }
        _ => false,
    }
}

pub struct Symbol {
    pub name: String,
    pub location: LspLocation,
}

pub struct Report {
    pub entries: Vec<Symbol>,
    pub incomplete: bool,
}

fn entry(item: &Value) -> Option<Symbol> {
    let name = item.get("name")?.as_str()?;
    let kind = item.get("kind")?.as_u64()?;
    let loc = item.get("location")?;
    let uri = loc.get("uri")?.as_str()?;
    let wire = loc.get("range")?;
    wire.get("start")?.as_object()?;
    wire.get("end")?.as_object()?;
    let range = LspRange::deserialize(wire).ok()?;
    if name.len() > 512
        || name.trim().is_empty()
        || kind == 0
        || uri.len() > 4096
        || !uri.starts_with("file://")
        || (range.start.line, range.start.character) > (range.end.line, range.end.character)
        || [range.start.line, range.start.character, range.end.line, range.end.character]
            .iter()
            .any(|&v| v > i32::MAX as u32)
    {
        return None;
    }
    Some(Symbol {
        name: name.into(),
        location: LspLocation { uri: uri.into(), range: range.into() },
    })
}

fn decode(result: Value) -> Result<Report, LspError> {
    let items = match result {
        Value::Null => Vec::new(),
        Value::Array(items) => items,
        _ => return Err(LspError::Protocol("Invalid workspace symbols".into())),
    };
    let count = items.len();
    let entries: Vec<_> = items.iter().take(MAX_ENTRIES).filter_map(entry).collect();
    Ok(Report { incomplete: entries.len() < count, entries })
}

impl LspClient {
    #[must_use]
    pub fn supports_workspace_symbols(&self) -> bool {
        self.workspace_symbols.get() == Some(&true)
    }

    pub async fn workspace_symbols(
        &self,
        query: &str,
        cancel: oneshot::Receiver<()>,
    ) -> Result<Report, LspError> {
        if !self.supports_workspace_symbols()
            || self.status() != LspStatus::Ready
            || query.trim().is_empty()
            || query.chars().count() > MAX_QUERY
            || query.contains(char::is_control)
        {
            return Err(LspError::Protocol("Unsupported workspace symbol request".into()));
        }
        let result = self
            .request_bounded(
                "workspace/symbol",
                json!({"query":query}),
                Duration::from_secs(4),
                MAX_BYTES,
                async {
                    let _ = cancel.await;
                },
            )
            .await?;
        decode(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_symbols_require_static_support_and_complete_locations() {
        let supported = |v| provider(&json!({"capabilities":{"workspaceSymbolProvider":v}}));
        assert!(supported(json!(true)));
        assert!(supported(json!({"resolveProvider":true})));
        for v in [Value::Null, json!(false), json!("yes"), json!({"resolveProvider":1})] {
            assert!(!supported(v));
        }
        let value = json!({"name":"A","kind":1,"location":{"uri":"file:///a","range":{
            "start":{"line":1,"character":1},"end":{"line":1,"character":2}
        }}});
        for bad in [
            Value::Null,
            json!([1, 1]),
            json!({"line":1,"character":3}),
            json!({"line":-1,"character":1}),
        ] {
            let mut item = value.clone();
            item["location"]["range"]["start"] = bad;
            assert!(entry(&item).is_none());
        }
        let mut partial = value.clone();
        partial["location"] = json!({"uri":"file:///a"});
        assert!(entry(&partial).is_none());
        let report = decode(Value::Array(vec![value; MAX_ENTRIES + 1])).expect("bounded list");
        assert_eq!(report.entries.len(), MAX_ENTRIES);
        assert!(report.incomplete);
        assert!(decode(Value::Null).expect("no matches").entries.is_empty());
    }
}
