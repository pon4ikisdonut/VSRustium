//! Decode the envelope first. A frame's byte limit is not a bound on the
//! number of JSON values it might otherwise allocate on the reader task.
use super::{LspError, Value, MAX_CONFIG_ITEMS};
use serde::de::{Error, IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use std::fmt;

const MAX_REQUEST_ID_BYTES: usize = 4096;

#[derive(Deserialize)]
pub(super) struct Message<'a> {
    #[serde(borrow, default, deserialize_with = "present")]
    pub id: Option<&'a RawValue>,
    #[serde(default, deserialize_with = "present")]
    pub method: Option<String>,
    #[serde(borrow)]
    pub params: Option<&'a RawValue>,
    #[serde(borrow)]
    result: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    error: Option<&'a RawValue>,
}

// A field explicitly set to null is not missing. In particular a null
// method or error must not turn a message into a successful response.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
}

impl Message<'_> {
    pub fn request_id(&self) -> Option<Value> {
        let raw = self.id?.get();
        if raw.len() > MAX_REQUEST_ID_BYTES {
            return None;
        }
        if raw.starts_with('"') {
            serde_json::from_str::<String>(raw).ok().map(Value::String)
        } else {
            raw.parse::<i64>().ok().map(Value::from)
        }
    }

    pub fn response(&self) -> Result<Value, LspError> {
        if let Some(error) = self.error {
            #[derive(Default, Deserialize)]
            struct RpcError {
                code: Option<i64>,
                message: Option<String>,
            }
            let err: RpcError = serde_json::from_str(error.get()).unwrap_or_default();
            return Err(LspError::Rpc {
                code: err.code.unwrap_or(-32603),
                message: err.message.unwrap_or_else(|| "unknown LSP error".into()),
            });
        }
        match self.result {
            Some(raw) => Ok(serde_json::from_str(raw.get())?),
            None => Ok(Value::Null),
        }
    }

    pub fn configuration_reply(&self, id: Value) -> Value {
        #[derive(Deserialize)]
        struct Config {
            #[serde(deserialize_with = "count_items")]
            items: usize,
        }
        let config = self
            .params
            .map(RawValue::get)
            .filter(|s| s.starts_with('{'))
            .and_then(|s| serde_json::from_str::<Config>(s).ok());
        super::configuration_reply(&id, config.map(|c| c.items))
    }
}

fn count_items<'de, D: Deserializer<'de>>(de: D) -> Result<usize, D::Error> {
    struct Count;
    impl<'de> Visitor<'de> for Count {
        type Value = usize;

        fn expecting(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt.write_str("a configuration item array")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            for n in 0..=MAX_CONFIG_ITEMS {
                if seq.next_element::<IgnoredAny>()?.is_none() {
                    return Ok(n);
                }
            }
            Err(A::Error::custom("too many configuration items"))
        }
    }
    de.deserialize_seq(Count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(params: &str) -> Value {
        // The large field can precede both the ID and the escaped method.
        let text = format!(r#"{{"params":{params},"id":"a","method":"workspace\/configuration"}}"#);
        let msg = serde_json::from_str::<Message<'_>>(&text).unwrap();
        assert_eq!(msg.method.as_deref(), Some("workspace/configuration"));
        assert_eq!(msg.params.unwrap().get(), params);
        let reply = msg.configuration_reply(msg.request_id().unwrap());
        assert_eq!(reply["id"], "a");
        reply
    }

    #[test]
    fn configuration_accepts_empty_and_maximum_batches_without_collecting_fields() {
        for n in [0, 1, MAX_CONFIG_ITEMS] {
            let items = vec![r#"{"section":"one","extra":[{},2]}"#; n].join(",");
            let response = reply(&format!(r#"{{"items":[{items}]}}"#));
            let result = response["result"].as_array().unwrap();
            assert_eq!(result.len(), n);
            assert!(result.iter().all(Value::is_null));
        }
    }

    #[test]
    fn configuration_rejects_missing_malformed_duplicate_and_excess_items_with_a_small_error() {
        let excess = "0,".repeat(MAX_CONFIG_ITEMS);
        for params in [
            "{}",
            "[[]]",
            r#"{"items":false}"#,
            r#"{"items":null}"#,
            r#"{"items":[],"items":[]}"#,
            &format!(r#"{{"items":[{excess}0]}}"#),
        ] {
            let response = reply(params);
            assert_eq!(response["error"]["code"], -32602);
            assert!(response.get("result").is_none());
            assert!(response.to_string().len() < 200);
        }
    }

    #[test]
    fn null_error_and_id_are_distinct_from_missing_fields() {
        let null = serde_json::from_str::<Message<'_>>(r#"{"id":1,"result":null}"#).unwrap();
        assert_eq!(null.response().unwrap(), Value::Null);
        for raw in [r#"{"id":1,"error":null}"#, r#"{"id":1,"error":null,"result":true}"#] {
            let msg = serde_json::from_str::<Message<'_>>(raw).unwrap();
            assert!(matches!(msg.response(), Err(LspError::Rpc { code: -32603, .. })));
        }
        let msg = serde_json::from_str::<Message<'_>>(r#"{"id":null,"method":"x"}"#).unwrap();
        assert!(msg.id.is_some() && msg.request_id().is_none());
    }

    #[test]
    fn configuration_rejects_non_scalar_and_oversized_ids_and_null_methods() {
        for id in ["[]", "{}", "true", &format!(r#""{}""#, "x".repeat(MAX_REQUEST_ID_BYTES - 1))] {
            let text = format!(r#"{{"id":{id},"method":"workspace/configuration"}}"#);
            assert!(serde_json::from_str::<Message<'_>>(&text).unwrap().request_id().is_none());
        }
        let id = "x".repeat(MAX_REQUEST_ID_BYTES - 2);
        let raw = format!(r#"{{"id":"{id}","method":"x"}}"#);
        let msg = serde_json::from_str::<Message<'_>>(&raw).unwrap();
        assert_eq!(msg.request_id(), Some(Value::String(id)));
        assert!(serde_json::from_str::<Message<'_>>(r#"{"id":42,"method":null}"#).is_err());
    }
}
