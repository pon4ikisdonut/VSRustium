//! Full-document semantic tokens. A server's legend is local to its initialized session.

use super::{json, watch, Duration, LspClient, LspError, Value};

const MAX_TOKENS: usize = 65_536;

pub(super) fn capabilities() -> Value {
    json!({
        "dynamicRegistration": false,
        "requests": { "range": false, "full": true },
        "tokenTypes": [
            "namespace", "type", "class", "enum", "interface", "struct", "typeParameter",
            "parameter", "variable", "property", "enumMember", "event", "function", "method",
            "macro", "keyword", "modifier", "comment", "string", "number", "regexp", "operator",
            "decorator", "attribute", "builtinType", "const", "lifetime", "selfKeyword",
            "selfTypeKeyword", "typeAlias", "union", "escapeSequence", "boolean", "character"
        ],
        "tokenModifiers": [
            "declaration", "definition", "readonly", "static", "deprecated", "abstract",
            "async", "modification", "documentation", "defaultLibrary", "mutable", "unsafe",
            "controlFlow", "constant", "consuming", "injected", "intraDocLink", "library",
            "public", "reference", "trait", "associated"
        ],
        "formats": ["relative"],
        "overlappingTokenSupport": false,
        "multilineTokenSupport": false,
        "augmentsSyntaxTokens": true
    })
}

/// A single, non-empty, half-open interval in absolute UTF-16 wire coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub line: u32,
    pub start: u32,
    pub end: u32,
    pub kind: u32,
    pub modifiers: u32,
}

#[derive(Debug)]
pub struct Legend {
    types: Vec<String>,
    modifiers: Vec<String>,
}

impl Legend {
    pub(super) fn from_initialize_result(result: &Value) -> Option<Self> {
        let caps = &result["capabilities"];
        let provider = &caps["semanticTokensProvider"];
        let full = &provider["full"];
        if !(full == true || full.is_object())
            || caps.get("positionEncoding").is_some_and(|v| v != "utf-16")
        {
            return None;
        }
        let names = |key: &str| {
            let values = provider["legend"][key].as_array()?;
            if values.len() > 512 {
                return None;
            }
            values
                .iter()
                .map(|v| {
                    let name = v.as_str()?;
                    (!name.is_empty() && name.len() <= 128).then(|| name.to_owned())
                })
                .collect::<Option<Vec<_>>>()
        };
        let types = names("tokenTypes")?;
        let modifiers = names("tokenModifiers")?;
        (!types.is_empty()).then_some(Self { types, modifiers })
    }

    /// Look up a style once per distinct (kind, modifiers) pair in the document.
    #[must_use]
    pub fn style(&self, token: Token) -> Option<(&str, Vec<&str>)> {
        let kind = self.types.get(token.kind as usize)?;
        let modifiers = self
            .modifiers
            .iter()
            .take(32)
            .enumerate()
            .filter(|(bit, _)| token.modifiers & (1_u32 << bit) != 0)
            .map(|(_, name)| name.as_str())
            .collect();
        Some((kind, modifiers))
    }

    fn decode(&self, result: &Value) -> Option<Vec<Token>> {
        if result.is_null() {
            return Some(Vec::new());
        }
        let data = result.get("data")?.as_array()?;
        let (groups, rest) = data.as_chunks::<5>();
        if groups.len() > MAX_TOKENS || !rest.is_empty() {
            return None;
        }
        let mut tokens = Vec::with_capacity(groups.len());
        let (mut line, mut start, mut end) = (0_u32, 0_u32, 0_u32);
        let number = |v: &Value| u32::try_from(v.as_u64()?).ok();
        for group in groups {
            let delta_line = number(&group[0])?;
            let delta_start = number(&group[1])?;
            let length = number(&group[2])?;
            let kind = number(&group[3])?;
            let modifiers = number(&group[4])?;
            if length == 0
                || kind as usize >= self.types.len()
                || (self.modifiers.len() < 32 && modifiers >> self.modifiers.len() != 0)
            {
                return None;
            }
            if delta_line == 0 {
                // Same-line deltas are measured from the previous start, not its end.
                start = start.checked_add(delta_start)?;
                if start < end {
                    return None;
                }
            } else {
                line = line.checked_add(delta_line)?;
                start = delta_start;
            }
            end = start.checked_add(length)?;
            tokens.push(Token { line, start, end, kind, modifiers });
        }
        Some(tokens)
    }
}

impl LspClient {
    #[must_use]
    pub fn semantic_legend(&self) -> Option<&Legend> {
        self.semantic_legend.get()
    }

    /// Watch for server-initiated invalidations, e.g. after indexing a crate.
    #[must_use]
    pub fn semantic_refresh_receiver(&self) -> watch::Receiver<u64> {
        self.semantic_refresh.clone()
    }

    #[must_use]
    pub fn semantic_revision(&self) -> u64 {
        *self.semantic_refresh.borrow()
    }

    pub async fn semantic_tokens_full(&self, uri: &str) -> Result<Vec<Token>, LspError> {
        let legend = self
            .semantic_legend()
            .ok_or_else(|| LspError::Protocol("Full UTF-16 semantic tokens unavailable".into()))?;
        let result = self
            .request(
                "textDocument/semanticTokens/full",
                json!({"textDocument":{"uri":uri}}),
                Duration::from_secs(5),
            )
            .await?;
        legend
            .decode(&result)
            .ok_or_else(|| LspError::Protocol("Invalid or oversized semantic token data".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capabilities_with_legend() -> Value {
        json!({"capabilities": {"semanticTokensProvider": {
            "legend": { "tokenTypes": ["variable", "type"], "tokenModifiers": ["mutable", "readonly"] },
            "full": {"delta":true}, "range":true
        }}})
    }

    #[test]
    fn negotiate_only_full_utf16_with_a_valid_legend() {
        let mut caps = capabilities_with_legend();
        assert!(Legend::from_initialize_result(&caps).is_some());
        for full in [json!(null), json!(false), json!(1)] {
            caps["capabilities"]["semanticTokensProvider"]["full"] = full;
            assert!(Legend::from_initialize_result(&caps).is_none());
        }
        caps["capabilities"]["semanticTokensProvider"]["full"] = json!(true);
        caps["capabilities"]["positionEncoding"] = json!("utf-8");
        assert!(Legend::from_initialize_result(&caps).is_none());
        caps["capabilities"]["positionEncoding"] = json!("utf-16");
        assert!(Legend::from_initialize_result(&caps).is_some());
        caps["capabilities"]["semanticTokensProvider"]["legend"]["tokenTypes"] = json!(["type", 2]);
        assert!(Legend::from_initialize_result(&caps).is_none());
    }

    #[test]
    fn decode_relative_starts_and_server_specific_modifier_bits() {
        let legend = Legend::from_initialize_result(&capabilities_with_legend()).unwrap();
        let tokens = legend.decode(&json!({"data":[0,4,3,1,0, 0,5,1,0,2, 2,1,4,0,3]})).unwrap();
        assert_eq!(tokens[1], Token { line: 0, start: 9, end: 10, kind: 0, modifiers: 2 });
        assert_eq!(tokens[2], Token { line: 2, start: 1, end: 5, kind: 0, modifiers: 3 });
        assert_eq!(legend.style(tokens[0]), Some(("type", vec![])));
        assert_eq!(legend.style(tokens[1]), Some(("variable", vec!["readonly"])));
        assert_eq!(legend.style(tokens[2]), Some(("variable", vec!["mutable", "readonly"])));
        assert_eq!(legend.decode(&Value::Null), Some(vec![]));
    }

    #[test]
    fn reject_invalid_full_streams_without_partial_highlighting() {
        let legend = Legend::from_initialize_result(&capabilities_with_legend()).unwrap();
        for data in [
            json!([0, 0, 1, 0]),
            json!([0, 0, 0, 0, 0]),
            json!([0, 0, 1, 2, 0]),
            json!([0, 0, 1, 0, 4]),
            json!([0, -1, 1, 0, 0]),
            json!([0, 0, 3, 0, 0, 0, 2, 1, 0, 0]),
            json!([0, u32::MAX, 1, 0, 0]),
            json!([u32::MAX, 0, 1, 0, 0, 1, 0, 1, 0, 0]),
            json!([0, 0, 1.5, 0, 0]),
        ] {
            assert!(legend.decode(&json!({"data":data})).is_none());
        }
        assert!(legend.decode(&json!({"edits":[]})).is_none());
    }
}
