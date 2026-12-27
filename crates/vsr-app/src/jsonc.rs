//! Source ranges in already parsed JSONC. Shared by settings and workspace edits.

use anyhow::{ensure, Context, Result};
use std::ops::Range;

/// Locate a unique direct member by decoded key, including escaped spellings.
pub(crate) fn member_range(text: &str, key: &str) -> Result<Option<Range<usize>>> {
    let mut tokens = top_level_tokens(text);
    let open = tokens.next().context("Missing JSONC object")?;
    ensure!(&text[open] == "{", "Expected a JSONC object");
    let mut found = None;
    while let Some(name) = tokens.next() {
        if &text[name.clone()] == "}" {
            return Ok(found);
        }
        let colon = tokens.next().context("Missing colon")?;
        ensure!(&text[colon] == ":", "Expected colon after member name");
        let span = tokens.next().context("Missing member value")?;
        if serde_json::from_str::<String>(&text[name])? == key {
            ensure!(found.is_none(), "Duplicate {key} in JSONC object");
            found = Some(span);
        }
        let separator = tokens.next().context("Unclosed JSONC object")?;
        match &text[separator] {
            "}" => return Ok(found),
            "," => {}
            _ => anyhow::bail!("Expected comma or closing brace"),
        }
    }
    anyhow::bail!("Unclosed JSONC object")
}

pub(crate) struct ArrayItem {
    pub(crate) value: Range<usize>,
    pub(crate) comma: Option<usize>,
}

pub(crate) struct ArrayLayout {
    pub(crate) open: usize,
    pub(crate) items: Vec<ArrayItem>,
    pub(crate) close: usize,
}

/// Byte positions in a parsed array, including its brackets and trailing comma.
/// Trivia between these ranges is deliberately left in the original text.
pub(crate) fn array_layout(text: &str) -> Result<ArrayLayout> {
    let mut tokens = top_level_tokens(text).peekable();
    let open = tokens.next().context("Missing JSONC array")?;
    ensure!(&text[open.clone()] == "[", "Expected a JSONC array");
    let mut items = Vec::new();
    while let Some(value) = tokens.next() {
        if &text[value.clone()] == "]" {
            ensure!(tokens.next().is_none(), "Unexpected data after JSONC array");
            return Ok(ArrayLayout { open: open.start, items, close: value.start });
        }
        let comma = tokens.next_if(|r| &text[r.clone()] == ",").map(|r| r.start);
        ensure!(
            comma.is_some() || tokens.peek().is_some_and(|r| &text[r.clone()] == "]"),
            "Expected comma or closing bracket"
        );
        items.push(ArrayItem { value, comma });
    }
    anyhow::bail!("Unclosed JSONC array")
}

// Input has already passed the JSONC parser. Skip trivia and treat nested values as one token.
pub(crate) fn top_level_tokens(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let bytes = text.as_bytes();
    let mut i = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let mut root = true;
    std::iter::from_fn(move || {
        let mut start = None;
        let mut depth = 0;
        while i < bytes.len() {
            let at = i;
            let c = bytes[i];
            i += 1;
            match c {
                b'/' if bytes.get(i) == Some(&b'/') => {
                    i += text[i..].find('\n').unwrap_or(bytes.len() - i);
                    continue;
                }
                b'/' if bytes.get(i) == Some(&b'*') => {
                    i += 1;
                    i += text[i..].find("*/")? + 2;
                    continue;
                }
                b'"' => {
                    while i < bytes.len() {
                        i += 1;
                        match bytes[i - 1] {
                            b'\\' => i += 1,
                            b'"' => break,
                            _ => {}
                        }
                    }
                }
                b'{' | b'[' if root => root = false,
                b'{' | b'[' => depth += 1,
                b'}' | b']' if depth > 0 => depth -= 1,
                c if c.is_ascii_whitespace() => continue,
                b'0'..=b'9' | b'-' | b'n' | b't' | b'f' => {
                    while bytes
                        .get(i)
                        .is_some_and(|c| c.is_ascii_alphanumeric() || b".-+".contains(c))
                    {
                        i += 1;
                    }
                }
                _ => {}
            }
            start.get_or_insert(at);
            if depth == 0 {
                return Some(start?..i);
            }
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn array_ranges_skip_bom_comments_strings_and_nested_delimiters() -> Result<()> {
        let source = concat!(
            "\u{feff}/* [ ] */\r\n[",
            r#"{"title":"☃ ], \"/*", "items":[1,2,]}, // ]
               -1.2e+3 /* , */ , true, null, ["//", "],"],"µ",] // end"#
        );
        vsr_config::parse_jsonc_value(source)?;
        let layout = array_layout(source)?;
        assert_eq!(&source[..layout.open], "\u{feff}/* [ ] */\r\n");
        assert_eq!(&source[layout.close..], "] // end");
        let raw: Vec<_> = layout.items.iter().map(|item| &source[item.value.clone()]).collect();
        assert_eq!(
            raw,
            [
                r#"{"title":"☃ ], \"/*", "items":[1,2,]}"#,
                "-1.2e+3",
                "true",
                "null",
                r#"["//", "],"]"#,
                r#""µ""#
            ]
        );
        for item in layout.items {
            assert_eq!(source.as_bytes()[item.comma.unwrap()], b',');
        }
        assert!(array_layout("[ /* empty */ ]")?.items.is_empty());
        assert!(array_layout("[{} // last\n]")?.items[0].comma.is_none());
        assert!(array_layout("{}").is_err());
        Ok(())
    }

    #[test]
    fn member_range_uses_decoded_direct_keys_only() -> Result<()> {
        let source = r#"{"other":{"name":"x"},"na\u006de" /* value */ : "α","last":true}"#;
        assert_eq!(&source[member_range(source, "name")?.unwrap()], r#""α""#);
        assert_eq!(&source[member_range(source, "last")?.unwrap()], "true");
        assert!(member_range(source, "missing")?.is_none());
        assert!(member_range(r#"{"path":1,"p\u0061th":1}"#, "path").is_err());
        Ok(())
    }
}
