//! Read-only inlay hints. Keep only plain text, kind and UTF-16 position.
use super::{json, watch, Duration, LanguageId, LspClient, LspError, LspPosition, LspRange, Value};

mod pattern;
mod providers;
pub(super) use providers::Providers;

const MAX_HINTS: usize = 1024;
const MAX_LABEL: usize = 256;
const MAX_PARTS: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Type,
    Parameter,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Hint {
    pub position: LspPosition,
    pub kind: Kind,
    pub label: String,
}

pub(super) fn supported(result: &Value) -> bool {
    let caps = &result["capabilities"];
    let provider = &caps["inlayHintProvider"];
    (provider == true || provider.is_object())
        && caps.get("positionEncoding").is_none_or(|v| v == "utf-16")
}

fn label(value: &Value) -> Option<String> {
    // Never keep actions, edits, locations, markup, tooltips or opaque data.
    let mut label = String::new();
    match value {
        Value::String(s) if s.len() <= MAX_LABEL => label.push_str(s),
        Value::Array(parts) if parts.len() <= MAX_PARTS => {
            for part in parts {
                let text = part["value"].as_str()?;
                if text.len() > MAX_LABEL - label.len() {
                    return None;
                }
                label.push_str(text);
            }
        }
        _ => return None,
    }
    if label.trim().is_empty() || label.chars().any(|c| {
        c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return None;
    }
    Some(label)
}

fn position(p: LspPosition) -> (u32, u32) {
    (p.line, p.character)
}

fn decode(value: &Value, range: LspRange) -> Result<Vec<Hint>, LspError> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let items = value
        .as_array()
        .filter(|v| v.len() <= MAX_HINTS)
        .ok_or_else(|| LspError::Protocol("Invalid or oversized inlay hint response".into()))?;
    let mut hints = Vec::new();
    for item in items {
        let kind = match item["kind"].as_u64() {
            Some(1) => Kind::Type,
            Some(2) => Kind::Parameter,
            _ => continue,
        };
        let Some(line) = item["position"]["line"].as_u64().and_then(|v| u32::try_from(v).ok())
        else {
            continue;
        };
        let Some(character) =
            item["position"]["character"].as_u64().and_then(|v| u32::try_from(v).ok())
        else {
            continue;
        };
        let point = LspPosition { line, character };
        if !(position(range.start)..=position(range.end)).contains(&position(point)) {
            continue;
        }
        if let Some(label) = label(&item["label"]) {
            hints.push(Hint { position: point, kind, label });
        }
    }
    hints.sort_by_key(|h| position(h.position));
    Ok(hints)
}

impl LspClient {
    /// True for providers requiring neither a language nor a path match.
    #[must_use]
    pub fn supports_inlay_hints(&self) -> bool {
        self.inlay_providers.get().is_some_and(|p| p.matches(None))
    }

    /// Language-only check. Path-restricted providers need a concrete URI.
    #[must_use]
    pub fn supports_inlay_hints_for_file(&self, language: LanguageId) -> bool {
        self.inlay_providers.get().is_some_and(|p| p.matches(Some(language.as_str())))
    }

    /// Check the exact file and language sent by didOpen. Matching is
    /// lexical and never probes the path or expands a server-supplied glob.
    #[must_use]
    pub fn supports_inlay_hints_for_uri(&self, uri: &str, language: LanguageId) -> bool {
        self.matches_inlay_document(uri, Some(language.as_str()))
    }

    fn matches_inlay_document(&self, uri: &str, language: Option<&str>) -> bool {
        let Some(providers) = self.inlay_providers.get() else { return false };
        let Some(path) = pattern::local_path(uri) else { return false };
        // A mapped server receives a translated path. Never match its
        // pattern against a host path that the server does not see.
        providers.matches_file(language, self.workspace.is_none().then_some(path.as_str()))
    }

    #[must_use]
    pub fn inlay_refresh_receiver(&self) -> watch::Receiver<u64> {
        self.inlay_refresh.clone()
    }

    #[must_use]
    pub fn inlay_revision(&self) -> u64 {
        *self.inlay_refresh.borrow()
    }

    pub async fn inlay_hints(&self, uri: &str, range: LspRange) -> Result<Vec<Hint>, LspError> {
        self.scoped_hints(uri, None, range).await
    }

    pub async fn inlay_hints_for_file(
        &self,
        uri: &str,
        language: LanguageId,
        range: LspRange,
    ) -> Result<Vec<Hint>, LspError> {
        self.scoped_hints(uri, Some(language.as_str()), range).await
    }

    async fn scoped_hints(
        &self,
        uri: &str,
        language: Option<&str>,
        range: LspRange,
    ) -> Result<Vec<Hint>, LspError> {
        let revision = self.inlay_revision();
        if !self.matches_inlay_document(uri, language)
            || position(range.start) >= position(range.end)
        {
            return Err(LspError::Protocol(
                "Invalid or unsupported UTF-16 inlay hint range".into(),
            ));
        }
        let result = self
            .request(
                "textDocument/inlayHint",
                json!({"textDocument": {"uri":uri}, "range":range}),
                Duration::from_secs(4),
            )
            .await?;
        if self.inlay_revision() != revision {
            return Err(LspError::Protocol("Inlay hint provider changed".into()));
        }
        decode(&result, range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inlay_negotiation_requires_static_support_and_utf16() {
        for provider in [json!(true), json!({}), json!({"resolveProvider":true})] {
            let mut caps = json!({"capabilities":{"inlayHintProvider":provider}});
            assert!(supported(&caps));
            caps["capabilities"]["positionEncoding"] = json!("utf-16");
            assert!(supported(&caps));
            caps["capabilities"]["positionEncoding"] = json!("utf-8");
            assert!(!supported(&caps));
        }
        for provider in [Value::Null, json!(false), json!("yes")] {
            assert!(!supported(&json!({"capabilities":{"inlayHintProvider":provider}})));
        }
    }

    #[test]
    fn inlay_labels_are_bounded_plain_text_with_positions_in_document_order() {
        let range = LspRange {
            start: LspPosition { line: 2, character: 1 },
            end: LspPosition { line: 3, character: 4 },
        };
        let raw = json!([
            {"position":range.end,"kind":2,"label":[{"value":"width","command":{"command":"ignore"}},{"value":":"}],"textEdits":[]},
            {"position":range.start,"kind":1,"label":": 🦀","tooltip":"ignore"},
            {"position":range.start,"kind":9,"label":"unknown"},
            {"position":{"line":2,"character":0},"kind":1,"label":"early"},
            {"position":{"line":3,"character":5},"kind":1,"label":"late"},
            {"position":{"line":-1,"character":0},"kind":1,"label":"bad"},
            {"position":range.start,"kind":1,"label":"\u{202e}unsafe"},
            {"position":range.start,"kind":1,"label":"two\nlines"}
        ]);
        let hints = decode(&raw, range).expect("inlay data");
        assert_eq!(
            hints,
            [
                Hint { position: range.start, kind: Kind::Type, label: ": 🦀".into() },
                Hint { position: range.end, kind: Kind::Parameter, label: "width:".into() }
            ]
        );
        assert!(decode(&Value::Null, range).expect("no hints").is_empty());
        assert!(decode(&json!(vec![Value::Null; MAX_HINTS + 1]), range).is_err());
        assert!(label(&json!("a".repeat(MAX_LABEL + 1))).is_none());
        assert!(label(&json!(vec![json!({"value":"x"}); MAX_PARTS + 1])).is_none());
        assert!(label(&json!([{"value":"x"}, {"value":1}])).is_none());
    }
}
