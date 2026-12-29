//! A registration belongs to one initialized server. Only local file
//! documents already routed to this server can request hints.
use super::pattern::Pattern;
use serde::{Deserialize, Deserializer};
use serde_json::{value::RawValue, Value};
use std::{collections::BTreeMap, sync::RwLock};
use tokio::sync::watch;

const MAX_BYTES: usize = 16 * 1024;
const MAX_PROVIDERS: usize = 32;
const MAX_FILTERS: usize = 16;
const METHOD: &str = "textDocument/inlayHint";

// Require objects, since serde also accepts positional arrays for structs.
fn object<'a, T: Deserialize<'a>>(raw: &'a str) -> Option<T> {
    if !raw.starts_with('{') {
        return None;
    }
    serde_json::from_str(raw).ok()
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    #[serde(default, deserialize_with = "present")]
    language: Option<String>,
    #[serde(default, deserialize_with = "present")]
    scheme: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pattern: Option<GlobPattern>,
}

// LSP 3.18 DocumentFilter.pattern. The folder name is descriptive only:
// never look up a different root by name or add a server-provided folder.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum BaseUri {
    Uri(String),
    Folder { uri: String, name: String },
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum GlobPattern {
    Plain(String),
    Relative {
        #[serde(rename = "baseUri")]
        base: BaseUri,
        pattern: String,
    },
}

impl GlobPattern {
    fn compile(self) -> Option<Pattern> {
        match self {
            Self::Plain(glob) => Pattern::parse(&glob),
            Self::Relative { base, pattern } => {
                let uri = match base {
                    BaseUri::Uri(uri) => uri,
                    BaseUri::Folder { uri, name } => {
                        if name.trim().is_empty()
                            || name.len() > 1024
                            || name.contains(char::is_control)
                        {
                            return None;
                        }
                        uri
                    }
                };
                Pattern::relative(&uri, &pattern)
            }
        }
    }
}

struct FileFilter {
    language: Option<String>,
    pattern: Option<Pattern>,
}

#[derive(Default)]
struct Selector {
    // An empty list means all files in this client's document scope.
    files: Vec<FileFilter>,
}

impl Selector {
    fn parse(raw: &str) -> Option<Self> {
        if raw == "null" {
            return Some(Self::default());
        }
        let filters: Vec<&RawValue> = serde_json::from_str(raw).ok()?;
        Self::collect(filters.into_iter().map(|filter| object(filter.get())))
    }

    fn collect(filters: impl ExactSizeIterator<Item = Option<Filter>>) -> Option<Self> {
        if !(1..=MAX_FILTERS).contains(&filters.len()) {
            return None;
        }
        let mut files = Vec::new();
        for filter in filters {
            let Filter { language, scheme, pattern } = filter?;
            if language.is_none() && scheme.is_none() && pattern.is_none() {
                return None;
            }
            if language.as_ref().is_some_and(|id| {
                !(1..=64).contains(&id.len())
                    || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
            }) {
                return None;
            }
            let pattern = match pattern {
                Some(input) => Some(input.compile()?),
                None => None,
            };
            if let Some(s) = scheme {
                if !(1..=64).contains(&s.len())
                    || !s.as_bytes()[0].is_ascii_alphabetic()
                    || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
                {
                    return None;
                }
                // Other schemes cannot match any local file. They must not
                // turn into unconstrained alternatives in a mixed selector.
                if s != "file" {
                    continue;
                }
            }
            files.push(FileFilter { language, pattern });
        }
        (!files.is_empty()).then_some(Self { files })
    }

    fn matches(&self, language: Option<&str>, path: Option<&str>, budget: &mut usize) -> bool {
        self.files.is_empty()
            || self.files.iter().any(|f| {
                f.language.as_deref().is_none_or(|id| Some(id) == language)
                    && f.pattern.as_ref().is_none_or(|p| path.is_some_and(|s| p.matches(s, budget)))
            })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration<'a> {
    id: String,
    method: String,
    #[serde(borrow, rename = "registerOptions", default, deserialize_with = "present")]
    options: Option<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options<'a> {
    #[serde(default, deserialize_with = "present")]
    id: Option<String>,
    #[serde(borrow, rename = "documentSelector")]
    selector: &'a RawValue,
    #[serde(default, rename = "resolveProvider")]
    _resolve: bool,
    #[serde(default, rename = "workDoneProgress")]
    _progress: bool,
}

type Registry = BTreeMap<String, Selector>;

fn valid_id(id: &str) -> bool {
    (1..=256).contains(&id.len())
}

fn batch(add: bool, raw: &str) -> Option<Registry> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Add<'a> {
        #[serde(borrow)]
        registrations: Vec<&'a RawValue>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Remove<'a> {
        // The misspelling is part of the LSP wire format.
        #[serde(borrow, alias = "unregistrations")]
        unregisterations: Vec<&'a RawValue>,
    }
    if raw.len() > MAX_BYTES {
        return None;
    }
    let entries = if add {
        object::<Add>(raw)?.registrations
    } else {
        object::<Remove>(raw)?.unregisterations
    };
    if !(1..=MAX_PROVIDERS).contains(&entries.len()) {
        return None;
    }
    let mut changes = Registry::new();
    for entry in entries {
        let Registration { id, method, options } = object(entry.get())?;
        if method != METHOD || !valid_id(&id) || options.is_some() != add {
            return None;
        }
        let selector = match options {
            Some(raw) => {
                let options = object::<Options>(raw.get())?;
                if options.id.as_ref().is_some_and(|inner| inner != &id) {
                    return None;
                }
                Selector::parse(options.selector.get())?
            }
            None => Selector::default(),
        };
        if changes.insert(id, selector).is_some() {
            return None;
        }
    }
    Some(changes)
}

#[derive(Default)]
pub(in crate::client) struct Providers {
    anonymous: Option<Selector>,
    named: RwLock<Registry>,
}

impl Providers {
    pub(in crate::client) fn new(result: &Value) -> Self {
        if !super::supported(result) {
            return Self::default();
        }
        let provider = &result["capabilities"]["inlayHintProvider"];
        let selector = match provider.get("documentSelector") {
            None | Some(Value::Null) => Some(Selector::default()),
            Some(Value::Array(filters))
                if filters.len() <= MAX_FILTERS && filters.iter().all(Value::is_object) =>
            {
                Selector::collect(filters.iter().map(|f| Filter::deserialize(f).ok()))
            }
            _ => None,
        };
        let Some(selector) = selector else { return Self::default() };
        // StaticRegistrationOptions.id is revocable in the same namespace
        // as later registrations. A malformed ID must not become permanent.
        match provider.get("id") {
            None => Self { anonymous: Some(selector), ..Self::default() },
            Some(Value::String(id)) if valid_id(id) => Self {
                named: RwLock::new(Registry::from([(id.clone(), selector)])),
                ..Self::default()
            },
            _ => Self::default(),
        }
    }

    pub(super) fn matches(&self, language: Option<&str>) -> bool {
        self.matches_file(language, None)
    }

    pub(super) fn matches_file(&self, language: Option<&str>, path: Option<&str>) -> bool {
        let mut budget = 128 * 1024;
        let mut matches = |s: &Selector| s.matches(language, path, &mut budget);
        self.anonymous.as_ref().is_some_and(&mut matches)
            || self.named.read().is_ok_and(|map| map.values().any(matches))
    }

    pub(in crate::client) fn update(
        &self,
        method: &str,
        params: Option<&RawValue>,
        refresh: &watch::Sender<u64>,
    ) -> bool {
        let add = method == "client/registerCapability";
        let Some(changes) = params.and_then(|raw| batch(add, raw.get())) else { return false };
        // Validate the entire batch before changing any ID. Publish the new
        // revision with the registry change, including removal of the last ID.
        refresh.send_if_modified(|revision| {
            let Ok(mut current) = self.named.write() else { return false };
            if (add && current.len() + changes.len() > MAX_PROVIDERS)
                || changes.keys().any(|id| current.contains_key(id) == add)
            {
                return false;
            }
            if add {
                current.extend(changes);
            } else {
                current.retain(|id, _| !changes.contains_key(id));
            }
            *revision = revision.wrapping_add(1);
            true
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, value::to_raw_value};

    fn add(id: &str, selector: Value) -> Value {
        json!({"method":METHOD,"id":id,"registerOptions":{"documentSelector":selector}})
    }

    #[test]
    fn inlay_selectors_never_drop_an_unsupported_constraint() {
        for raw in [
            "[]",
            "[{}]",
            r#"[["rust","file"]]"#,
            r#"[{"scheme":"file","language":null}]"#,
            r#"[{"language":"rust","language":"plaintext"}]"#,
            r#"[{"scheme":"file"},{"language":"rust","pattern":"**/a[.rs"}]"#,
            r#"[{"language":"rust","pattern":null}]"#,
            r#"[{"language":"rust","pattern":{"baseUri":"file:///a","pattern":"../**"}}]"#,
            r#"[{"scheme":"file","pattern":"**","pattern":"**/a.rs"}]"#,
            r#"[{"scheme":"file"},{"scheme":"*"}]"#,
            r#"[{"language":"rust","notebook":"jupyter"}]"#,
            r#"[{"language":"*"}]"#,
            r#"[{"scheme":"untitled"}]"#,
        ] {
            assert!(Selector::parse(raw).is_none(), "{raw}");
        }
        let all = Selector::parse(r#"[{"scheme":"file"}]"#).expect("all files");
        assert!(all.matches(Some("rust"), None, &mut 0) && all.matches(None, None, &mut 0));
        let fixed = Providers::new(&json!({"capabilities":{"inlayHintProvider":{
            "documentSelector":[{"language":"typescriptreact"},{"language":"rust","scheme":"file"}]
        }}}));
        assert!(fixed.matches(Some("typescriptreact")) && fixed.matches(Some("rust")));
        assert!(!fixed.matches(None) && !fixed.matches(Some("typescript")));
        let many = vec![json!({"language":"rust"}); MAX_FILTERS + 1];
        assert!(Selector::parse(&json!(many).to_string()).is_none());
    }

    #[test]
    fn inlay_relative_selectors_preserve_language_scheme_and_exact_workspace_uri() {
        let selector = json!([
            {"language":"rust","scheme":"file","pattern":{
                "baseUri":{"uri":"file:///alpha","name":"beta"},"pattern":"src/**/*.rs"}},
            {"language":"python","pattern":{"baseUri":"file:///beta/src/","pattern":"*.py"}},
            {"scheme":"untitled","pattern":{"baseUri":"file:///beta","pattern":"**"}}
        ]);
        let fixed = Providers::new(&json!({"capabilities":{"inlayHintProvider":{
            "documentSelector":selector
        }}}));
        let dynamic = Providers::default();
        let (refresh, revision) = watch::channel(0);
        let request = to_raw_value(&json!({"registrations":[add("ok", selector)]})).unwrap();
        assert!(dynamic.update("client/registerCapability", Some(&request), &refresh));
        for providers in [&fixed, &dynamic] {
            let permit = |lang, file| providers.matches_file(Some(lang), Some(file));
            assert!(permit("rust", "/alpha/src/main.rs"));
            assert!(!permit("rust", "/alpha/src2/main.rs"));
            assert!(!permit("rust", "/beta/src/main.rs"));
            assert!(!permit("python", "/alpha/src/main.rs"));
            assert!(permit("python", "/beta/src/main.py"));
            assert!(!permit("python", "/beta/src/sub/main.py"));
            assert!(!providers.matches(Some("rust")));
            assert!(!providers.matches_file(None, Some("/alpha/src/main.rs")));
        }
        let remove =
            to_raw_value(&json!({"unregisterations":[{"id":"ok","method":METHOD}]})).unwrap();
        assert!(dynamic.update("client/unregisterCapability", Some(&remove), &refresh));
        assert_eq!(*revision.borrow(), 2);
        assert!(!dynamic.matches_file(Some("rust"), Some("/alpha/src/main.rs")));
        assert!(fixed.matches_file(Some("rust"), Some("/alpha/src/main.rs")));
    }

    #[test]
    fn inlay_relative_malformed_registration_rejects_the_whole_batch() {
        let providers = Providers::default();
        let (refresh, revision) = watch::channel(0);
        for pattern in [
            r#"["file:///work","**"]"#,
            r#"{"baseUri":["file:///work","name"],"pattern":"**"}"#,
            r#"{"baseUri":{"uri":"file:///work"},"pattern":"**"}"#,
            r#"{"baseUri":{"uri":"file:///work","name":""},"pattern":"**"}"#,
            r#"{"baseUri":{"uri":"file:///work","name":"A","extra":0},"pattern":"**"}"#,
            r#"{"baseUri":{"uri":"file:///work","u\u0072i":"file:///b","name":"B"},"pattern":"**"}"#,
            r#"{"baseUri":"file:///a","base\u0055ri":"file:///b","pattern":"**"}"#,
            r#"{"baseUri":"file:///a","pattern":"**","pattern":"*.rs"}"#,
            r#"{"baseUri":"file:///a","pattern":"**","notebook":false}"#,
            r#"{"baseUri":"untitled:///work","pattern":"**"}"#,
            r#"{"baseUri":"file:///work","pattern":"../**"}"#,
            r#"{"baseUri":"file:///work","pattern":null}"#,
        ] {
            let raw = r#"{"registrations":[
                {"method":"textDocument/inlayHint","id":"a","registerOptions":{"documentSelector":null}},
                {"method":"textDocument/inlayHint","id":"b","registerOptions":{"documentSelector":[
                    {"scheme":"file"},{"language":"rust","pattern":PATTERN}
                ]}}
            ]}"#.replace("PATTERN", pattern);
            let raw = RawValue::from_string(raw).unwrap();
            assert!(
                !providers.update("client/registerCapability", Some(&raw), &refresh),
                "{pattern}"
            );
        }
        assert_eq!(*revision.borrow(), 0);
        assert!(!providers.matches(Some("rust")));
    }

    #[test]
    fn inlay_static_and_dynamic_filters_match_whole_alternatives() {
        let selector = json!([
            {"language":"rust","scheme":"file","pattern":"**/src/**/*.rs"},
            {"language":"python","pattern":"**/*.py"},
            {"scheme":"untitled","language":"rust"},
            {"pattern":"**/special.txt"}
        ]);
        let fixed = Providers::new(&json!({"capabilities":{"inlayHintProvider":{
            "documentSelector":selector
        }}}));
        let dynamic = Providers::default();
        let (refresh, revision) = watch::channel(0);
        let register = |items: Value| {
            let raw = to_raw_value(&json!({"registrations":items})).unwrap();
            dynamic.update("client/registerCapability", Some(&raw), &refresh)
        };
        assert!(!register(json!([
            add("ok", selector.clone()),
            add(
                "bad",
                json!([
                    {"scheme":"file"}, {"pattern":"**/a[bc]"}
                ])
            )
        ])));
        assert_eq!(*revision.borrow(), 0);
        assert!(register(json!([add("ok", selector)])));
        for p in [&fixed, &dynamic] {
            assert!(!p.matches(Some("rust")) && !p.matches(None));
            let permit = |lang, path| p.matches_file(lang, Some(path));
            assert!(permit(Some("rust"), "/work/src/a.rs"));
            assert!(!permit(Some("rust"), "/work/test/a.rs"));
            assert!(!permit(Some("rust"), "/work/src/a.py"));
            assert!(!permit(Some("python"), "/work/src/a.rs"));
            assert!(permit(Some("python"), "/work/src/a.py"));
            assert!(permit(None, "/work/special.txt"));
            assert!(!permit(None, "/work/src/a.rs"));
        }
    }

    #[test]
    fn inlay_registration_ids_are_shared_bounded_and_validated_before_commit() {
        let initialized = |id: Value| {
            Providers::new(&json!({"capabilities":{"inlayHintProvider":{
                "id":id, "documentSelector":[{"language":"rust"}]
            }}}))
        };
        let providers = initialized(json!("initial"));
        let (refresh, revision) = watch::channel(0);
        let register = |entries: Value| {
            let raw = to_raw_value(&json!({"registrations":entries})).unwrap();
            providers.update("client/registerCapability", Some(&raw), &refresh)
        };
        let first = add("first", json!([{"language":"plaintext"}]));
        let mut second = add("second", json!([{"language":"python"}]));
        for invalid in [Value::Null, json!(1), json!([]), json!(""), json!("x".repeat(257))] {
            assert!(!initialized(invalid.clone()).matches(Some("rust")));
            second["registerOptions"]["id"] = invalid;
            assert!(!register(json!([first, second])));
        }
        second["registerOptions"]["id"] = json!("different");
        assert!(!register(json!([first, second])));
        assert!(!register(json!([first, add("initial", Value::Null)])));
        assert_eq!(*revision.borrow(), 0);
        assert!(providers.matches(Some("rust")) && !providers.matches(Some("plaintext")));

        second["registerOptions"]["id"] = json!("second");
        assert!(register(json!([first, second])));
        assert!(providers.matches(Some("python")) && providers.matches(Some("plaintext")));
        let rest: Vec<_> = (3..MAX_PROVIDERS).map(|i| add(&i.to_string(), Value::Null)).collect();
        assert!(register(json!(rest)));
        assert!(!register(json!([add("overflow", Value::Null)])));
        assert_eq!(*revision.borrow(), 2);
    }

    #[test]
    fn inlay_registration_batches_are_bounded_and_atomic() {
        let providers = Providers::default();
        let (refresh, revision) = watch::channel(0);
        let update = |method, value: Value| {
            let raw = to_raw_value(&value).expect("test request");
            providers.update(method, Some(&raw), &refresh)
        };
        let register =
            |entries| update("client/registerCapability", json!({"registrations":entries}));
        let one = add("first", json!([{"language":"rust"}]));
        let next = add("second", Value::Null);
        assert!(register(json!([one])));
        for invalid in [
            json!([next, one]),
            json!([next, next]),
            json!([next, {"method":"textDocument/hover","id":"hover","registerOptions":{}}]),
            json!([next, {"method":METHOD,"id":"bad","registerOptions":{}}]),
            json!([next, add(&"x".repeat(257), Value::Null)]),
            json!([]),
        ] {
            assert!(!register(invalid));
        }
        assert!(!update(
            "client/unregisterCapability",
            json!({"unregisterations":[
                {"id":"first","method":METHOD},{"id":"missing","method":METHOD}
            ]})
        ));
        assert_eq!(*revision.borrow(), 1);
        assert!(providers.matches(Some("rust")) && !providers.matches(Some("plaintext")));
        let rest: Vec<_> = (1..MAX_PROVIDERS).map(|i| add(&i.to_string(), Value::Null)).collect();
        assert!(register(json!(rest)));
        assert!(providers.matches(Some("plaintext")));
        assert!(!register(json!([next])));
        assert_eq!(*revision.borrow(), 2);
        let valid = json!({"registrations":[next]}).to_string();
        assert!(batch(true, &valid).is_some());
        let oversized = valid.replacen('{', &format!("{{{}", " ".repeat(MAX_BYTES)), 1);
        assert!(batch(true, &oversized).is_none());
    }
}
