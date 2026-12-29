//! Static, local UTF-16 Code Lens. Only a position and a title can cross
//! the boundary into the picker. Commands and their arguments are inert.
use super::{json, LspClient, LspError, LspRange, LspStatus, Value};
use serde::Deserialize;
use std::time::Duration;
use tokio::sync::oneshot;

const MAX_ITEMS: usize = 256;
const MAX_RESPONSE: usize = 256 * 1024;
const MAX_RESOLVES: usize = 4;
const MAX_DATA: usize = 4096;
const MAX_TITLE: usize = 512;

pub(super) struct Provider {
    resolve: bool,
}

impl Provider {
    pub(super) fn from_initialize(caps: &Value) -> Option<Self> {
        let options = caps.pointer("/capabilities/codeLensProvider")?.as_object()?;
        if options.contains_key("documentSelector") {
            return None;
        }
        let resolve = match options.get("resolveProvider") {
            None => false,
            Some(value) => value.as_bool()?,
        };
        Some(Self { resolve })
    }
}

/// A finite, manual snapshot. No opaque server values leave this module.
#[derive(Debug, Default)]
pub struct Report {
    pub titles: Vec<(LspRange, String)>,
    pub skipped: usize,
}

fn range(item: &Value) -> Option<LspRange> {
    let value = item.get("range")?;
    value.get("start")?.as_object()?;
    value.get("end")?.as_object()?;
    let range = LspRange::deserialize(value).ok()?;
    (range.start.line == range.end.line && range.start.character <= range.end.character)
        .then_some(range)
}

fn title(item: &Value) -> Option<String> {
    let cmd = item.get("command")?;
    let name = cmd.get("command")?.as_str()?;
    let title = cmd.get("title")?.as_str()?;
    if name.is_empty() || title.len() > MAX_TITLE || title.trim().is_empty() {
        return None;
    }
    Some(title.to_owned())
}

fn resolve_params(item: &Value, original: LspRange) -> Option<Value> {
    if !item["command"].is_null() {
        return None;
    }
    let mut params = json!({"range": original});
    if let Some(data) = item.get("data") {
        if serde_json::to_vec(data).ok()?.len() > MAX_DATA {
            return None;
        }
        params["data"] = data.clone();
    }
    Some(params)
}

impl LspClient {
    #[must_use]
    pub fn supports_code_lens(&self) -> bool {
        self.lens_provider.get().is_some()
    }

    /// The caller validates both UTF-16 endpoints against one immutable
    /// document snapshot before any opaque data is sent back to this server.
    pub async fn code_lenses(
        &self,
        uri: &str,
        valid: impl Fn(LspRange) -> bool,
        mut cancel: oneshot::Receiver<()>,
    ) -> Result<Report, LspError> {
        let provider = self
            .lens_provider
            .get()
            .ok_or_else(|| LspError::Protocol("No local UTF-16 Code Lens provider".into()))?;
        let items = self
            .request_bounded(
                "textDocument/codeLens",
                json!({"textDocument": {"uri": uri}}),
                Duration::from_secs(4),
                MAX_RESPONSE,
                async {
                    let _ = (&mut cancel).await;
                },
            )
            .await?;
        let items = match items {
            Value::Null => return Ok(Report::default()),
            Value::Array(items) if items.len() <= MAX_ITEMS => items,
            _ => return Err(LspError::Protocol("Invalid or oversized Code Lens list".into())),
        };
        let mut report = Report { skipped: items.len(), ..Default::default() };
        let mut remaining = if provider.resolve { MAX_RESOLVES } else { 0 };
        for item in items {
            let Some(original) = range(&item).filter(|r| valid(*r)) else { continue };
            let label = if let Some(label) = title(&item) {
                label
            } else {
                if remaining == 0 {
                    continue;
                }
                let Some(params) = resolve_params(&item, original) else { continue };
                if self.status() != LspStatus::Ready
                    || !matches!(cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty))
                {
                    return Err(LspError::Closed);
                }
                remaining -= 1;
                let reply = self
                    .request_bounded(
                        "codeLens/resolve",
                        params,
                        Duration::from_millis(750),
                        16 * 1024,
                        async {
                            let _ = (&mut cancel).await;
                        },
                    )
                    .await;
                let resolved = match reply {
                    Ok(value) if range(&value) == Some(original) => value,
                    Err(err @ (LspError::Closed | LspError::Rpc { code: -32801, .. })) => {
                        return Err(err)
                    }
                    Err(LspError::Timeout(_)) => {
                        remaining = 0;
                        continue;
                    }
                    _ => continue,
                };
                let Some(label) = title(&resolved) else { continue };
                label
            };
            report.titles.push((original, label));
            report.skipped -= 1;
        }
        report.titles.sort_by_key(|(r, _)| (r.start.line, r.start.character));
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_lens_requires_static_options_and_only_round_trips_small_data() {
        let provider =
            |value| Provider::from_initialize(&json!({"capabilities":{"codeLensProvider":value}}));
        assert!(!provider(json!({})).unwrap().resolve);
        assert!(provider(json!({"resolveProvider":true})).unwrap().resolve);
        for value in
            [Value::Null, json!(true), json!({"resolveProvider":0}), json!({"documentSelector":[]})]
        {
            assert!(provider(value).is_none());
        }
        let r = json!({"start":{"line":2,"character":0},"end":{"line":2,"character":1}});
        let mut item = json!({"range":r, "data": {"k": 3}, "uri":"file:///ignored"});
        item["range"]["ignored"] = json!("never reflected");
        let original = range(&item).unwrap();
        assert_eq!(resolve_params(&item, original), Some(json!({"range":r,"data":{"k":3}})));
        item["data"] = json!("x".repeat(MAX_DATA));
        assert!(resolve_params(&item, original).is_none());
        item["data"] = Value::Null;
        item["command"] = json!({"title":"a".repeat(MAX_TITLE+1),"command":"ignored"});
        assert!(title(&item).is_none());
        assert!(resolve_params(&item, original).is_none());
        item["range"]["end"]["line"] = json!(3);
        assert!(range(&item).is_none());
    }
}
