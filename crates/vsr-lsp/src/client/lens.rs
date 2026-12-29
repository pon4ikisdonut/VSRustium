//! Static, local UTF-16 Code Lens. No command execution. A Rust host may
//! additionally accept typed locations for its native references viewer.
use super::{
    json, LanguageId, LspClient, LspError, LspLocation, LspPosition, LspRange, LspStatus, Value,
};
use serde::Deserialize;
use std::time::Duration;
use tokio::sync::oneshot;

const MAX_ITEMS: usize = 256;
const MAX_RESPONSE: usize = 256 * 1024;
const MAX_RESOLVES: usize = 4;
const MAX_DATA: usize = 4096;
const MAX_TITLE: usize = 512;
pub(super) const SHOW_REFERENCES: &str = "rust-analyzer.showReferences";

#[derive(Debug)]
pub struct References {
    pub locations: Vec<LspLocation>,
    pub incomplete: bool,
}

#[derive(Debug)]
pub struct Lens {
    pub range: LspRange,
    pub title: String,
    pub references: Option<References>,
}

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
    pub titles: Vec<Lens>,
    pub skipped: usize,
}

fn location_range(item: &Value) -> Option<LspRange> {
    let value = item.get("range")?;
    value.get("start")?.as_object()?;
    value.get("end")?.as_object()?;
    let range = LspRange::deserialize(value).ok()?;
    ((range.start.line, range.start.character) <= (range.end.line, range.end.character)
        && [range.start.line, range.start.character, range.end.line, range.end.character]
            .iter()
            .all(|&v| v <= i32::MAX as u32))
    .then_some(range)
}

fn range(item: &Value) -> Option<LspRange> {
    location_range(item).filter(|r| r.start.line == r.end.line)
}

// rust-analyzer serializes spaces and punctuation with its own URI encoder
// and lowercases Windows drive letters. Compare decoded local paths once.
// In particular, do not case-fold a directory name or resolve dot segments.
fn same_source(uri: &str, source: &str) -> bool {
    let path = |value: &str| {
        if value.len() > 3 * 4096 + 7 || value.contains(' ') {
            return None;
        }
        let mut path = super::workspace::decode_file_path(value)?;
        if path.contains('\\')
            || path.contains(char::is_control)
            || path[1..].split('/').any(|part| matches!(part, "" | "." | ".."))
        {
            return None;
        }
        if cfg!(windows)
            && matches!(path.as_bytes(), [b'/', b'a'..=b'z' | b'A'..=b'Z', b':', b'/', ..])
        {
            path[1..2].make_ascii_uppercase();
        }
        Some(path)
    };
    path(uri).is_some_and(|p| path(source).as_ref() == Some(&p))
}

fn references(
    item: &Value,
    source: &str,
    original: LspRange,
    valid: &impl Fn(LspRange) -> bool,
) -> Option<References> {
    let [uri, position, locations] = item.pointer("/command/arguments")?.as_array()?.as_slice()
    else {
        return None;
    };
    if !same_source(uri.as_str()?, source) || !position.is_object() {
        return None;
    }
    let point = LspPosition::deserialize(position).ok()?;
    let key = |p: LspPosition| (p.line, p.character);
    // AboveWholeItem covers the whole declaration, but the command
    // position is still the start of its name, possibly on a later line.
    if (original.start == original.end && point != original.start)
        || (original.start != original.end
            && !(key(original.start)..key(original.end)).contains(&key(point)))
        || !valid(LspRange { start: point, end: point })
    {
        return None;
    }
    let raw = locations.as_array()?;
    let locations: Vec<_> = raw
        .iter()
        .take(128)
        .filter_map(|location| {
            let uri = location.get("uri")?.as_str()?;
            if uri.len() > 4096 || !uri.starts_with("file://") {
                return None;
            }
            let range = location_range(location)?;
            if same_source(uri, source) && !valid(range) {
                return None;
            }
            Some(LspLocation { uri: uri.to_owned(), range: range.into() })
        })
        .collect();
    Some(References { incomplete: locations.len() != raw.len(), locations })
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
    /// Opt in before initialization only when a native location viewer is
    /// available for this local Rust session. No run or debug support.
    pub fn enable_rust_reference_lenses(&mut self, language: LanguageId) {
        if language == LanguageId::Rust
            && self.workspace.is_none()
            && self.status() == LspStatus::Starting
        {
            self.rust_reference_lenses = true;
        }
    }

    #[must_use]
    pub fn supports_rust_reference_lenses(&self) -> bool {
        self.rust_reference_lenses && self.supports_code_lens()
    }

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
        let rust = self.supports_rust_reference_lenses();
        for mut item in items {
            let read_range = if rust { location_range } else { range };
            let Some(original) = read_range(&item).filter(|r| valid(*r)) else { continue };
            if item["command"].is_null() {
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
                        if rust { 64 * 1024 } else { 16 * 1024 },
                        async {
                            let _ = (&mut cancel).await;
                        },
                    )
                    .await;
                item = match reply {
                    Ok(value) if read_range(&value) == Some(original) => value,
                    Err(err @ (LspError::Closed | LspError::Rpc { code: -32801, .. })) => {
                        return Err(err)
                    }
                    Err(LspError::Timeout(_)) => {
                        remaining = 0;
                        continue;
                    }
                    _ => continue,
                };
            }
            let Some(title) = title(&item) else { continue };
            let references = if rust && item["command"]["command"] == SHOW_REFERENCES {
                let Some(locations) = references(&item, uri, original, &valid) else { continue };
                Some(locations)
            } else if original.start.line == original.end.line {
                None
            } else {
                continue;
            };
            report.titles.push(Lens { range: original, title, references });
            report.skipped -= 1;
        }
        report.titles.sort_by_key(|lens| (lens.range.start.line, lens.range.start.character));
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_reference_lens_accepts_only_equivalent_local_uri_spellings() {
        let source = "file:///F:/%D0%96%20%28Orbit%29%21%27/src/lib.rs";
        assert!(same_source("file:///F:/%d0%96%20(Orbit)!'/src/lib.rs", source));
        assert_eq!(same_source("file:///f:/%d0%96%20(Orbit)!'/src/lib.rs", source), cfg!(windows));
        assert!(same_source(
            "file:///home/(rust)/src/lib.rs",
            "file:///home/%28rust%29/src/lib.rs"
        ));
        for uri in [
            "file:///F:/%d0%96%20(Orbit)!'/src/Lib.rs",
            "file:///G:/%d0%96%20(Orbit)!'/src/lib.rs",
            "file:///F:/%d0%96%20(Orbit)!'/src%2flib.rs",
            "file:///F:/%d0%96%20(Orbit)!'/src%5clib.rs",
            "file:///F:/%d0%96%20(Orbit)!'/src/%2e/lib.rs",
            "file:///F:/%d0%96%20(Orbit)!'/src/lib.rs#L1",
            "file://host/F:/%d0%96%20(Orbit)!'/src/lib.rs",
            "file:///F:/%d0%96%20%2528Orbit%29%21%27/src/lib.rs",
            "file:///F:/%d0%96%20(Orbit)!'/src/lib.rs?",
            "file:///F:/%d0%96%20(Orbit)!'/src/lib.rs%00",
        ] {
            assert!(!same_source(uri, source), "{uri}");
        }
    }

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
