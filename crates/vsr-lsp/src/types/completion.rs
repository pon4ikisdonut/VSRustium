//! Plain completion items. An unsupported edit must never turn into a label
//! insertion. Validate the wire shape here and the document ranges in the editor.
use super::LspRange;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "camelCase")]
pub enum LspCompletionEdit {
    Text { range: LspRange, new_text: String },
    InsertReplace { insert: LspRange, replace: LspRange, new_text: String },
}

impl LspCompletionEdit {
    #[must_use]
    pub fn new_text(&self) -> &str {
        match self {
            Self::Text { new_text, .. } | Self::InsertReplace { new_text, .. } => new_text,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LspCompletionItem {
    pub label: String,
    pub kind: Option<u32>,
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insert_text: Option<String>,
    pub sort_text: Option<String>,
    pub filter_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_edit: Option<LspCompletionEdit>,
}

fn plain(item: &Value) -> bool {
    ["insertTextFormat", "insertTextMode"]
        .iter()
        .all(|key| item.get(*key).is_none_or(|value| value.as_u64() == Some(1)))
}

fn edit_shape(edit: &Value) -> bool {
    // Serde also accepts positional arrays for structs. The protocol only
    // permits named ranges and position objects, never tuples or a mix.
    let range = |r: &Value| r["start"].is_object() && r["end"].is_object();
    match (edit.get("range"), edit.get("insert"), edit.get("replace")) {
        (Some(r), None, None) => range(r),
        (None, Some(i), Some(r)) => range(i) && range(r),
        _ => false,
    }
}

impl LspCompletionItem {
    /// An explicit edit wins over insertText. filterText affects ranking only.
    #[must_use]
    pub fn insertion(&self) -> &str {
        self.text_edit
            .as_ref()
            .map(LspCompletionEdit::new_text)
            .or(self.insert_text.as_deref())
            .unwrap_or(&self.label)
    }

    fn parse(item: &Value) -> Option<Self> {
        if !item.is_object()
            || !plain(item)
            || item.get("command").is_some()
            || item.get("textEditText").is_some()
            || item
                .get("additionalTextEdits")
                .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
            || item.get("textEdit").is_some_and(|edit| !edit_shape(edit))
            || item.get("insertText").is_some_and(|v| !v.is_string())
        {
            return None;
        }
        let mut candidate = Self::deserialize(item).ok()?;
        let text = candidate.insertion();
        if candidate.label.is_empty()
            || candidate.label.len() > 1024
            || text.is_empty()
            || text.len() > 16 * 1024
            || text.contains('\0')
            || candidate.sort_text.as_ref().is_some_and(|s| s.len() > 4096)
            || candidate.filter_text.as_ref().is_some_and(|s| s.len() > 4096)
        {
            return None;
        }
        if candidate.text_edit.is_some() {
            candidate.insert_text = None;
        }
        candidate.detail = candidate.detail.filter(|s| s.len() <= 4096);
        Some(candidate)
    }

    /// Accept either CompletionItem[] or a CompletionList. No edit defaults
    /// are advertised, so refuse lists that would require inheriting them.
    #[must_use]
    pub fn list_from_json(value: &Value) -> Vec<Self> {
        if value.get("itemDefaults").is_some_and(|defaults| {
            !defaults.is_object() || !plain(defaults) || defaults.get("editRange").is_some()
        }) {
            return Vec::new();
        }
        let items = value.as_array().or_else(|| value.get("items").and_then(Value::as_array));
        let Some(items) = items else { return Vec::new() };
        items.iter().filter_map(Self::parse).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn completion_plain_edits_take_priority_and_keep_filter_and_sort_keys() {
        let p = json!({"line":0,"character":1});
        let r = json!({"start":p,"end":p});
        let items = LspCompletionItem::list_from_json(&json!({"isIncomplete":false,"items":[
            {"label":"plain","textEdit":{"range":r,"newText":"yes"},"insertText":"ignored","filterText":"match","sortText":"a"},
            {"label":"pair","textEdit":{"insert":r,"replace":r,"newText":"pair()"},"additionalTextEdits":[]},
            {"label":"fallback","insertTextFormat":1,"insertTextMode":1}
        ]}));
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].insertion(), "yes");
        assert_eq!(items[0].filter_text.as_deref(), Some("match"));
        assert_eq!(items[0].sort_text.as_deref(), Some("a"));
        assert!(matches!(items[1].text_edit, Some(LspCompletionEdit::InsertReplace { .. })));
        assert_eq!(items[2].insertion(), "fallback");
    }

    #[test]
    fn completion_unsupported_shapes_never_fall_back_to_the_label() {
        let p = json!({"line":0,"character":1});
        let r = json!({"start":p,"end":p});
        let t = json!({"range":r,"newText":"edit"});
        for raw in [
            json!({"command":{"command":"anything"}}),
            json!({"additionalTextEdits":[t]}),
            json!({"additionalTextEdits":{}}),
            json!({"insertTextFormat":2,"insertText":"$1"}),
            json!({"insertTextFormat":"1"}),
            json!({"insertTextMode":2}),
            json!({"insertText":null}),
            json!({"textEditText":"x"}),
            json!({"textEdit":null}),
            json!({"textEdit":{"range":r,"insert":r,"replace":r,"newText":"x"}}),
            json!({"textEdit":{"insert":r,"newText":"x"}}),
            json!({"textEdit":{"range":{"start":[0,1],"end":p},"newText":"x"}}),
            json!({"textEdit":{"range":r,"newText":5}}),
            json!({"textEdit":{"range":r,"newText":"\0"}}),
            json!({"textEdit":{"range":r,"newText":"x".repeat(16 * 1024 + 1)}}),
        ] {
            let mut item = raw;
            item["label"] = json!("fallback");
            assert!(LspCompletionItem::list_from_json(&json!([item])).is_empty());
        }
        for defaults in [json!({"editRange":r}), json!({"insertTextFormat":2})] {
            let list = json!({"items":[{"label":"x"}],"itemDefaults":defaults});
            assert!(LspCompletionItem::list_from_json(&list).is_empty());
        }
    }
}
