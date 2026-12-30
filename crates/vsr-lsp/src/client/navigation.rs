//! Static providers for requests with the same Position and Location wire format.
use super::{LspClient, LspLocation, LspRange, LspStatus, Range, Value};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Navigation {
    Definition,
    Implementation,
    TypeDefinition,
}

impl Navigation {
    pub(super) fn method(self) -> &'static str {
        match self {
            Self::Definition => "textDocument/definition",
            Self::Implementation => "textDocument/implementation",
            Self::TypeDefinition => "textDocument/typeDefinition",
        }
    }

    pub(super) fn location(self, item: &Value) -> Option<LspLocation> {
        if self == Self::Definition {
            return crate::types::parse_single_location(item);
        }
        // A server must not turn a malformed link or a positional JSON
        // array accepted by serde into an automatic jump to another file.
        let range = |wire: &Value| {
            wire.get("start")?.as_object()?;
            wire.get("end")?.as_object()?;
            let r = Range::from(LspRange::deserialize(wire).ok()?);
            (r.start <= r.end).then_some(r)
        };
        let (uri, range) = match (item.get("uri"), item.get("targetUri")) {
            (Some(uri), None) => (uri, range(&item["range"])?),
            (None, Some(uri)) => {
                let target = range(&item["targetRange"])?;
                let selection = range(&item["targetSelectionRange"])?;
                if selection.start < target.start || selection.end > target.end {
                    return None;
                }
                (uri, selection)
            }
            _ => return None,
        };
        let uri = uri.as_str().filter(|uri| uri.len() <= 8192)?;
        Some(LspLocation { uri: uri.to_owned(), range })
    }
}

pub(super) struct Providers {
    definition: bool,
    implementation: bool,
    type_definition: bool,
}

// Only advertise static support. Never widen a non-null document selector
// to the entire server, even if the remaining fields look like normal options.
fn enabled(provider: &Value) -> bool {
    match provider {
        Value::Bool(true) => true,
        Value::Object(options) => {
            options.get("documentSelector").is_none_or(Value::is_null)
                && options.get("workDoneProgress").is_none_or(Value::is_boolean)
                && options.get("id").is_none_or(Value::is_string)
        }
        _ => false,
    }
}

impl Providers {
    pub(super) fn from_initialize(result: &Value) -> Self {
        let caps = &result["capabilities"];
        Self {
            // Existing F12 clients include servers that omit this field.
            definition: caps.get("definitionProvider").is_none_or(enabled),
            implementation: enabled(&caps["implementationProvider"]),
            type_definition: enabled(&caps["typeDefinitionProvider"]),
        }
    }
}

impl LspClient {
    #[must_use]
    pub fn supports_navigation(&self, kind: Navigation) -> bool {
        self.status() == LspStatus::Ready
            && self.navigation.get().is_some_and(|p| match kind {
                Navigation::Definition => p.definition,
                Navigation::Implementation => p.implementation,
                Navigation::TypeDefinition => p.type_definition,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn navigation_rejects_malformed_or_ambiguous_targets() {
        let kind = Navigation::TypeDefinition;
        let range = json!({"start":{"line":0,"character":1},"end":{"line":0,"character":2}});
        let link =
            json!({"targetUri":"file:///a","targetSelectionRange":range,"targetRange":range});
        assert!(kind.location(&link).is_some());
        for invalid in [
            json!({"uri":"file:///a","range":[[0,1],[0,2]]}),
            json!({"uri":"file:///a","range":range,"targetUri":"file:///b","targetSelectionRange":range,"targetRange":range}),
            json!({"targetUri":"file:///a","targetRange":range}),
            json!({"targetUri":"file:///a","targetSelectionRange":range,"targetRange":{"start":{"line":1,"character":0},"end":{"line":1,"character":4}}}),
        ] {
            assert!(kind.location(&invalid).is_none());
        }
    }

    #[test]
    fn navigation_requires_separate_static_providers() {
        let caps =
            Providers::from_initialize(&json!({"capabilities":{"typeDefinitionProvider":true}}));
        assert!(caps.definition && caps.type_definition && !caps.implementation);
        let caps = Providers::from_initialize(&json!({"capabilities":{
            "definitionProvider":false,"implementationProvider":{"workDoneProgress":true},
            "typeDefinitionProvider":{"documentSelector":null,"id":"static"}
        }}));
        assert!(!caps.definition && caps.implementation && caps.type_definition);
        for bad in [
            json!(false),
            json!(null),
            json!("true"),
            json!([]),
            json!({"documentSelector":[{"language":"rust"}]}),
            json!({"id":1}),
            json!({"workDoneProgress":"yes"}),
        ] {
            assert!(!enabled(&bad));
        }
    }
}
