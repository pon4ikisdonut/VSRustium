use serde::de::DeserializeOwned;
use vsr_core::{Result, VsrError};

/// Strips `//` line comments, `/* */` block comments, optional UTF-8 BOM, and trailing commas
/// before `}` or `]` while preserving UTF-8 string literals verbatim.
#[must_use]
pub fn strip_jsonc(input: &str) -> String {
    strip_comments(input, false).expect("permissive stripping cannot fail")
}

fn strip_comments(input: &str, reject_unclosed_comments: bool) -> Result<String> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;

    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        if ch == '"' {
            in_string = true;
            out.push('"');
            continue;
        }

        if ch == '/' {
            if let Some(&next_ch) = chars.peek() {
                if next_ch == '/' {
                    let _ = chars.next();
                    for c in chars.by_ref() {
                        if c == '\n' {
                            out.push('\n');
                            break;
                        }
                    }
                    continue;
                }
                if next_ch == '*' {
                    let _ = chars.next();
                    let mut prev = '\0';
                    let mut closed = false;
                    for c in chars.by_ref() {
                        if c == '\n' {
                            out.push('\n');
                        }
                        if prev == '*' && c == '/' {
                            closed = true;
                            break;
                        }
                        prev = c;
                    }
                    if !closed && reject_unclosed_comments {
                        return Err(VsrError::Json("unterminated block comment".into()));
                    }
                    continue;
                }
            }
        }

        out.push(ch);
    }

    Ok(strip_trailing_commas(&out))
}

fn strip_trailing_commas(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;

    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        if ch == '"' {
            in_string = true;
            out.push('"');
            continue;
        }

        if ch == ',' {
            let mut lookahead = chars.clone();
            let mut is_trailing = false;
            for next_ch in lookahead.by_ref() {
                if next_ch.is_whitespace() {
                    continue;
                }
                if matches!(next_ch, '}' | ']') {
                    is_trailing = true;
                }
                break;
            }
            if is_trailing {
                continue;
            }
        }

        out.push(ch);
    }

    out
}

/// Parses a JSONC string into a `serde_json::Value`.
pub fn parse_jsonc_value(input: &str) -> Result<serde_json::Value> {
    let stripped = strip_comments(input, true)?;
    if stripped.trim().is_empty() {
        return Ok(serde_json::Value::Object(serde_json::Map::new()));
    }
    serde_json::from_str(&stripped).map_err(|e| VsrError::Json(e.to_string()))
}

/// Parses a JSONC string directly into a typed `DeserializeOwned` structure.
pub fn parse_jsonc<T: DeserializeOwned>(input: &str) -> Result<T> {
    let value = parse_jsonc_value(input)?;
    serde_json::from_value(value).map_err(|e| VsrError::Json(e.to_string()))
}
