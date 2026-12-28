//! Full, incremental and range semantic tokens. The legend and result IDs belong to one session.

use super::{json, watch, Arc, Duration, LspClient, LspError, LspRange, Value};

const MAX_TOKENS: usize = 65_536;
const MAX_WORDS: usize = MAX_TOKENS * 5;
const MAX_ID_BYTES: usize = 4096;

pub(super) fn capabilities() -> Value {
    json!({
        "dynamicRegistration": false,
        "requests": { "range": true, "full": { "delta": true } },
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
    full: bool,
    range: bool,
    delta: Option<Arc<()>>,
}

/// Retain the original relative integers. Edits can split a token's five words.
#[derive(Debug)]
pub struct Baseline {
    session: Arc<()>,
    uri: String,
    result_id: String,
    words: Vec<u32>,
}

pub struct TokenSet {
    pub tokens: Vec<Token>,
    pub baseline: Option<Baseline>,
}

fn number(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok()
}

fn valid_range(range: LspRange) -> bool {
    let LspRange { start, end } = range;
    (start.line, start.character) < (end.line, end.character)
        && [start.line, start.character, end.line, end.character]
            .into_iter()
            .all(|n| n <= i32::MAX as u32)
}

/// The server may return edits in any order. All offsets are into the same
/// unmodified array. Build a single bounded output without repeated splices.
fn apply_edits(original: &[u32], edits: &[Value]) -> Option<Vec<u32>> {
    if edits.len() > MAX_TOKENS {
        return None;
    }
    let mut changes = Vec::with_capacity(edits.len());
    let mut inserted = 0;
    for edit in edits {
        let start = number(edit.get("start")?)? as usize;
        let end = start.checked_add(number(edit.get("deleteCount")?)? as usize)?;
        let data = match edit.get("data") {
            None => &[][..],
            Some(values) => values.as_array()?.as_slice(),
        };
        if end > original.len() || data.len() > MAX_WORDS - inserted {
            return None;
        }
        inserted += data.len();
        changes.push((start, end, data));
    }
    changes.sort_by_key(|&(start, _, _)| start);
    let mut cursor = 0;
    let mut len = inserted;
    for &(start, end, _) in &changes {
        len += start.checked_sub(cursor)?;
        cursor = end;
    }
    len += original.len() - cursor;
    if len > MAX_WORDS || !len.is_multiple_of(5) {
        return None;
    }
    let mut words = Vec::with_capacity(len);
    cursor = 0;
    for (start, end, data) in changes {
        words.extend_from_slice(&original[cursor..start]);
        for value in data {
            words.push(number(value)?);
        }
        cursor = end;
    }
    words.extend_from_slice(&original[cursor..]);
    Some(words)
}

impl Legend {
    pub(super) fn from_initialize_result(result: &Value) -> Option<Self> {
        let caps = &result["capabilities"];
        let provider = &caps["semanticTokensProvider"];
        let supported = |v: &Value| v == true || v.is_object();
        let full = supported(&provider["full"]);
        let range = supported(&provider["range"]);
        if !(full || range) || caps.get("positionEncoding").is_some_and(|v| v != "utf-16") {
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
        let delta = (provider["full"]["delta"] == true).then(|| Arc::new(()));
        (!types.is_empty()).then_some(Self { types, modifiers, full, range, delta })
    }

    /// Prefer a complete result (and subsequent deltas) when both methods exist.
    #[must_use]
    pub fn supports_full(&self) -> bool {
        self.full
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

    fn response(&self, uri: &str, previous: Option<&Baseline>, result: &Value) -> Option<TokenSet> {
        let (tokens, words) = self.stream(previous, result)?;
        let baseline = self.delta.as_ref().and_then(|session| {
            let id = result.get("resultId")?.as_str()?;
            (!id.is_empty() && id.len() <= MAX_ID_BYTES).then(|| Baseline {
                session: Arc::clone(session),
                uri: uri.to_owned(),
                result_id: id.to_owned(),
                words,
            })
        });
        Some(TokenSet { tokens, baseline })
    }

    fn range_response(&self, range: LspRange, result: &Value) -> Option<TokenSet> {
        // The first relative token is measured from the document origin.
        // Range results (even with a resultId) are never valid delta bases.
        let (tokens, _) = self.stream(None, result)?;
        if tokens.iter().any(|t| {
            t.end > i32::MAX as u32
                || (t.line, t.start) < (range.start.line, range.start.character)
                || (t.line, t.end) > (range.end.line, range.end.character)
        }) {
            return None;
        }
        Some(TokenSet { tokens, baseline: None })
    }

    fn stream(
        &self,
        previous: Option<&Baseline>,
        result: &Value,
    ) -> Option<(Vec<Token>, Vec<u32>)> {
        if result.is_null() {
            return Some((Vec::new(), Vec::new()));
        }
        let words = match (result.get("data"), result.get("edits")) {
            (Some(data), None) => {
                let values = data.as_array()?;
                if values.len() > MAX_WORDS {
                    return None;
                }
                values.iter().map(number).collect::<Option<Vec<_>>>()?
            }
            (None, Some(edits)) => apply_edits(&previous?.words, edits.as_array()?)?,
            _ => return None,
        };
        Some((self.decode(&words)?, words))
    }

    fn decode(&self, data: &[u32]) -> Option<Vec<Token>> {
        let (groups, rest) = data.as_chunks::<5>();
        if groups.len() > MAX_TOKENS || !rest.is_empty() {
            return None;
        }
        let mut tokens = Vec::with_capacity(groups.len());
        let (mut line, mut start, mut end) = (0_u32, 0_u32, 0_u32);
        for &[delta_line, delta_start, length, kind, modifiers] in groups {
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
        Ok(self.semantic_tokens(uri, None).await?.tokens)
    }

    /// Endpoints and returned tokens use absolute document UTF-16 coordinates.
    /// The caller checks individual line lengths against the same buffer revision.
    pub async fn semantic_tokens_range(
        &self,
        uri: &str,
        range: LspRange,
    ) -> Result<TokenSet, LspError> {
        let legend = self
            .semantic_legend()
            .filter(|legend| legend.range)
            .ok_or_else(|| LspError::Protocol("UTF-16 semantic token ranges unavailable".into()))?;
        if !valid_range(range) {
            return Err(LspError::Protocol("Invalid semantic token range".into()));
        }
        let result = self
            .request(
                "textDocument/semanticTokens/range",
                json!({"textDocument":{"uri":uri}, "range":range}),
                Duration::from_secs(5),
            )
            .await?;
        legend.range_response(range, &result).ok_or_else(|| {
            LspError::Protocol("Invalid or oversized semantic token range data".into())
        })
    }

    /// Ask for a delta only against a validated result for this URI and server.
    /// A delta request can also return a new full result or no tokens.
    pub async fn semantic_tokens(
        &self,
        uri: &str,
        previous: Option<&Baseline>,
    ) -> Result<TokenSet, LspError> {
        let legend = self
            .semantic_legend()
            .filter(|legend| legend.full)
            .ok_or_else(|| LspError::Protocol("Full UTF-16 semantic tokens unavailable".into()))?;
        let previous = previous.filter(|base| {
            base.uri == uri && legend.delta.as_ref().is_some_and(|s| Arc::ptr_eq(s, &base.session))
        });
        let mut params = json!({"textDocument":{"uri":uri}});
        let method = if let Some(base) = previous {
            params["previousResultId"] = json!(base.result_id);
            "textDocument/semanticTokens/full/delta"
        } else {
            "textDocument/semanticTokens/full"
        };
        let result = self.request(method, params, Duration::from_secs(5)).await?;
        legend
            .response(uri, previous, &result)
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
    fn negotiate_semantic_utf16_with_a_valid_legend() {
        let mut caps = capabilities_with_legend();
        assert_eq!(capabilities()["requests"]["full"]["delta"], true);
        assert_eq!(capabilities()["requests"]["range"], true);
        let both = Legend::from_initialize_result(&caps).unwrap();
        assert!(both.supports_full() && both.delta.is_some() && both.range);
        caps["capabilities"]["semanticTokensProvider"]["range"] = json!(false);
        for full in [json!(true), json!({}), json!({"delta":false}), json!({"delta":1})] {
            caps["capabilities"]["semanticTokensProvider"]["full"] = full;
            let legend = Legend::from_initialize_result(&caps).unwrap();
            assert!(legend.supports_full() && !legend.range);
            let set =
                legend.response("file:///a", None, &json!({"data":[], "resultId":"x"})).unwrap();
            assert!(set.baseline.is_none());
        }
        for full in [json!(null), json!(false), json!(1)] {
            caps["capabilities"]["semanticTokensProvider"]["full"] = full;
            assert!(Legend::from_initialize_result(&caps).is_none());
        }
        caps["capabilities"]["semanticTokensProvider"].as_object_mut().unwrap().remove("full");
        for range in [json!(false), json!(1), json!(null), json!("yes")] {
            caps["capabilities"]["semanticTokensProvider"]["range"] = range;
            assert!(Legend::from_initialize_result(&caps).is_none());
        }
        for range in [json!(true), json!({})] {
            caps["capabilities"]["semanticTokensProvider"]["range"] = range;
            let legend = Legend::from_initialize_result(&caps).unwrap();
            assert!(!legend.supports_full() && legend.range && legend.delta.is_none());
        }
        caps["capabilities"]["positionEncoding"] = json!("utf-8");
        assert!(Legend::from_initialize_result(&caps).is_none());
        caps["capabilities"]["positionEncoding"] = json!("utf-16");
        assert!(Legend::from_initialize_result(&caps).is_some());
        caps["capabilities"]["semanticTokensProvider"]["legend"]["tokenTypes"] = json!(["type", 2]);
        assert!(Legend::from_initialize_result(&caps).is_none());
    }

    #[test]
    fn semantic_range_is_absolute_bounded_and_never_a_delta_base() {
        use crate::LspPosition;
        let pos = |line, character| LspPosition { line, character };
        let range = LspRange { start: pos(2, 4), end: pos(3, 5) };
        assert!(valid_range(range));
        assert!(!valid_range(LspRange::default()));
        assert!(!valid_range(LspRange { start: range.end, end: range.start }));
        assert!(!valid_range(LspRange { end: pos(3, u32::MAX), ..range }));
        let legend = Legend::from_initialize_result(&capabilities_with_legend()).unwrap();
        let response = json!({"data":[2,4,1,1,0,1,3,2,0,0],"resultId":"ignored"});
        let set = legend.range_response(range, &response).unwrap();
        assert!(set.baseline.is_none());
        assert_eq!(set.tokens[0].line, 2);
        assert_eq!(set.tokens[1].end, 5);
        assert!(legend.range_response(range, &Value::Null).unwrap().tokens.is_empty());
        for invalid in [
            json!({"edits":[]}),
            json!({"data":[0,0,1,1,0]}),
            json!({"data":[2,3,2,1,0]}),
            json!({"data":[2,4,1,1,0,1,3,3,0,0]}),
            json!({"data":[4,0,1,1,0]}),
        ] {
            assert!(legend.range_response(range, &invalid).is_none());
        }
    }

    #[test]
    fn decode_relative_starts_and_server_specific_modifier_bits() {
        let legend = Legend::from_initialize_result(&capabilities_with_legend()).unwrap();
        let tokens = legend.decode(&[0, 4, 3, 1, 0, 0, 5, 1, 0, 2, 2, 1, 4, 0, 3]).unwrap();
        assert_eq!(tokens[1], Token { line: 0, start: 9, end: 10, kind: 0, modifiers: 2 });
        assert_eq!(tokens[2], Token { line: 2, start: 1, end: 5, kind: 0, modifiers: 3 });
        assert_eq!(legend.style(tokens[0]), Some(("type", vec![])));
        assert_eq!(legend.style(tokens[1]), Some(("variable", vec!["readonly"])));
        assert_eq!(legend.style(tokens[2]), Some(("variable", vec!["mutable", "readonly"])));
        assert!(legend.response("", None, &Value::Null).unwrap().tokens.is_empty());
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
            assert!(legend.response("", None, &json!({"data":data})).is_none());
        }
        assert!(legend.response("", None, &json!({"edits":[]})).is_none());
    }

    #[test]
    fn deltas_patch_original_words_and_can_be_replaced_by_a_full_result() {
        let legend = Legend::from_initialize_result(&capabilities_with_legend()).unwrap();
        let uri = "file:///test";
        let first = legend
            .response(
                uri,
                None,
                &json!({
                    "data":[0,1,2,0,0, 0,3,1,1,0, 2,1,1,0,0], "resultId":"a"
                }),
            )
            .unwrap()
            .baseline
            .unwrap();
        let edited = legend
            .response(
                uri,
                Some(&first),
                &json!({
                    "resultId":"b", "edits":[
                        {"start":11,"deleteCount":1,"data":[7]},
                        {"start":0,"deleteCount":5},
                        {"start":15,"deleteCount":0,"data":[0,1,2,1,0]}
                    ]
                }),
            )
            .unwrap();
        assert_eq!(edited.tokens.len(), 3);
        assert_eq!(edited.tokens[1], Token { line: 2, start: 7, end: 8, kind: 0, modifiers: 0 });
        let second = edited.baseline.unwrap();
        assert_eq!(second.result_id, "b");
        let unchanged = legend.response(uri, Some(&second), &json!({"edits":[]})).unwrap();
        assert_eq!(unchanged.tokens, edited.tokens);
        assert!(unchanged.baseline.is_none());
        let reset =
            legend.response(uri, Some(&second), &json!({"data":[], "resultId":"c"})).unwrap();
        assert!(reset.tokens.is_empty());
        assert_eq!(reset.baseline.unwrap().result_id, "c");
        let oversized = json!({"data":[], "resultId":"x".repeat(MAX_ID_BYTES + 1)});
        assert!(legend.response(uri, None, &oversized).unwrap().baseline.is_none());
    }

    #[test]
    fn invalid_or_oversized_edits_never_mutate_a_valid_baseline() {
        let legend = Legend::from_initialize_result(&capabilities_with_legend()).unwrap();
        let first = legend
            .response("", None, &json!({"data":[0,0,1,0,0],"resultId":"a"}))
            .unwrap()
            .baseline
            .unwrap();
        for edits in [
            json!([{"start":6,"deleteCount":0}]),
            json!([{"start":3,"deleteCount":3}]),
            json!([{"start":u32::MAX,"deleteCount":u32::MAX}]),
            json!([{"start":2,"deleteCount":2,"data":[1,0]},{"start":1,"deleteCount":2,"data":[0,1]}]),
            json!([{"start":1,"deleteCount":0,"data":[0]}]),
            json!([{"start":2,"deleteCount":1,"data":[0]}]),
            json!([{"start":3,"deleteCount":1,"data":[-1]}]),
            json!([{"start":3,"deleteCount":1,"data":[100]}]),
            json!([{"start":1,"data":[]}]),
            json!([{"start":0,"deleteCount":0,"data":null}]),
        ] {
            assert!(legend.response("", Some(&first), &json!({"edits": edits})).is_none());
        }
        assert!(legend.response("", Some(&first), &json!({"edits":[], "data":[]})).is_none());
        assert_eq!(first.words, [0, 0, 1, 0, 0]);
        let append = json!({"start":0,"deleteCount":0,"data":[0,0,1,0,0]});
        assert!(apply_edits(&vec![0; MAX_WORDS], &[append]).is_none());
        assert!(apply_edits(&[], &vec![Value::Null; MAX_TOKENS + 1]).is_none());
    }
}
