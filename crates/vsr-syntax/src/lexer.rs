//! Fast lexical fallback highlighter for languages without a compiled grammar
//! (YAML, SQL, Shell, Markdown, C++, PlainText, etc.).

use vsr_core::LanguageId;

use crate::token::{ceil_char_boundary, floor_char_boundary, HighlightKind, HighlightSpan};

/// Highlights `text[byte_start..byte_end]` using fast language-aware lexical rules.
pub fn lex_highlight_range(
    language: LanguageId,
    text: &str,
    byte_start: usize,
    byte_end: usize,
) -> Vec<HighlightSpan> {
    if language == LanguageId::PlainText {
        return Vec::new();
    }
    let start = floor_char_boundary(text, byte_start);
    let end = ceil_char_boundary(text, byte_end).max(start);
    if start >= end {
        return Vec::new();
    }

    match language {
        LanguageId::Markdown => lex_markdown(text, start, end),
        LanguageId::Yaml => lex_yaml(text, start, end),
        _ => lex_generic(language, text, start, end),
    }
}

fn lex_generic(language: LanguageId, text: &str, start: usize, end: usize) -> Vec<HighlightSpan> {
    let mut spans = Vec::new();
    let slice = &text[start..end];
    let bytes = slice.as_bytes();
    let mut i = 0usize;

    let hash_comments =
        matches!(language, LanguageId::Shell | LanguageId::Toml | LanguageId::Python);
    let dash_comments = language == LanguageId::Sql;
    let slash_comments = matches!(
        language,
        LanguageId::Cpp
            | LanguageId::C
            | LanguageId::Rust
            | LanguageId::Go
            | LanguageId::JavaScript
            | LanguageId::TypeScript
            | LanguageId::Tsx
            | LanguageId::Jsx
            | LanguageId::Jsonc
            | LanguageId::Css
    );

    while i < bytes.len() {
        let b = bytes[i];
        let abs = start + i;

        // Whitespace: skip quickly.
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Comments.
        if slash_comments && b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b'\n' {
                j += 1;
            }
            push_span(&mut spans, abs, start + j, HighlightKind::Comment);
            i = j;
            continue;
        }
        if slash_comments && b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let mut j = i + 2;
            while j + 1 < bytes.len() && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                j += 1;
            }
            j = if j + 1 < bytes.len() { j + 2 } else { bytes.len() };
            push_span(&mut spans, abs, start + j, HighlightKind::Comment);
            i = j;
            continue;
        }
        if hash_comments && b == b'#' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != b'\n' {
                j += 1;
            }
            push_span(&mut spans, abs, start + j, HighlightKind::Comment);
            i = j;
            continue;
        }
        if dash_comments && b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b'\n' {
                j += 1;
            }
            push_span(&mut spans, abs, start + j, HighlightKind::Comment);
            i = j;
            continue;
        }

        // Preprocessor / attribute directives (#include, @decorator).
        if (language == LanguageId::Cpp && b == b'#') || b == b'@' {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            if j > i + 1 {
                push_span(&mut spans, abs, start + j, HighlightKind::Attribute);
                i = j;
                continue;
            }
        }

        // Strings with escape highlighting.
        if b == b'"' || b == b'\'' || b == b'`' {
            let quote = b;
            let mut seg_start = i;
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'\\' && j + 1 < bytes.len() {
                    if j > seg_start {
                        push_span(&mut spans, start + seg_start, start + j, HighlightKind::String);
                    }
                    let esc_end = ceil_char_boundary(slice, j + 2);
                    push_span(&mut spans, start + j, start + esc_end, HighlightKind::Escape);
                    j = esc_end;
                    seg_start = j;
                    continue;
                }
                if bytes[j] == quote {
                    j += 1;
                    break;
                }
                j += 1;
            }
            if j > seg_start {
                push_span(&mut spans, start + seg_start, start + j, HighlightKind::String);
            }
            i = j;
            continue;
        }

        // Shell variable expansion ($VAR / ${VAR}).
        if language == LanguageId::Shell && b == b'$' {
            let mut j = i + 1;
            if j < bytes.len() && bytes[j] == b'{' {
                j += 1;
                while j < bytes.len() && bytes[j] != b'}' && bytes[j] != b'\n' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'}' {
                    j += 1;
                }
            } else {
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
            }
            if j > i + 1 {
                push_span(&mut spans, abs, start + j, HighlightKind::Variable);
                i = j;
                continue;
            }
        }

        // Numbers (hex, binary, decimal, float).
        if b.is_ascii_digit() {
            let mut j = i + 1;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'.')
            {
                j += 1;
            }
            push_span(&mut spans, abs, start + j, HighlightKind::Number);
            i = j;
            continue;
        }

        // Identifiers / keywords / functions / types.
        if b.is_ascii_alphabetic() || b == b'_' {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            let ident = &slice[i..j];
            let kind = classify_ident(language, ident, bytes, j);
            if kind != HighlightKind::Plain {
                push_span(&mut spans, abs, start + j, kind);
            }
            i = j;
            continue;
        }

        // Operators and punctuation.
        let ch_len = slice[i..].chars().next().map_or(1, char::len_utf8);
        let kind = match b {
            b'+' | b'-' | b'*' | b'/' | b'%' | b'=' | b'!' | b'<' | b'>' | b'&' | b'|' | b'^'
            | b'~' | b'?' | b':' => HighlightKind::Operator,
            b'(' | b')' | b'{' | b'}' | b'[' | b']' | b',' | b';' | b'.' => {
                HighlightKind::Punctuation
            }
            _ => HighlightKind::Plain,
        };
        if kind != HighlightKind::Plain {
            push_span(&mut spans, abs, abs + ch_len, kind);
        }
        i += ch_len;
    }

    spans
}

fn lex_yaml(text: &str, start: usize, end: usize) -> Vec<HighlightSpan> {
    let mut spans = Vec::new();
    let mut offset = start;
    for line in text[start..end].split_inclusive('\n') {
        let trimmed_len = line.trim_end_matches(&['\r', '\n'][..]).len();
        let content = &line[..trimmed_len];
        let leading = content.len() - content.trim_start().len();
        let body = &content[leading..];

        if body.starts_with('#') {
            push_span(&mut spans, offset + leading, offset + trimmed_len, HighlightKind::Comment);
        } else if body == "---" || body == "..." {
            push_span(&mut spans, offset + leading, offset + trimmed_len, HighlightKind::Operator);
        } else if let Some(colon_pos) = find_yaml_colon(body) {
            let key_start = offset + leading;
            let key_end = key_start + colon_pos;
            if key_end > key_start {
                push_span(&mut spans, key_start, key_end, HighlightKind::Property);
            }
            push_span(&mut spans, key_end, key_end + 1, HighlightKind::Punctuation);
            let val_rel = colon_pos + 1;
            let val_str = &body[val_rel..];
            let val_trim_start = val_str.len() - val_str.trim_start().len();
            let val_abs = offset + leading + val_rel + val_trim_start;
            let val = val_str.trim_start();
            if val.starts_with('#') {
                push_span(&mut spans, val_abs, offset + trimmed_len, HighlightKind::Comment);
            } else if !val.is_empty() {
                let kind = match val {
                    "true" | "false" | "null" | "~" | "yes" | "no" => HighlightKind::Constant,
                    v if v.starts_with('"') || v.starts_with('\'') => HighlightKind::String,
                    v if v.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '-')
                        && v.parse::<f64>().is_ok() =>
                    {
                        HighlightKind::Number
                    }
                    _ => HighlightKind::String,
                };
                let comment = val.find(" #");
                let val_end = comment.map_or(offset + trimmed_len, |hash| val_abs + hash);
                push_span(&mut spans, val_abs, val_end, kind);
                if let Some(hash) = comment {
                    push_span(
                        &mut spans,
                        val_abs + hash + 1,
                        offset + trimmed_len,
                        HighlightKind::Comment,
                    );
                }
            }
        } else if let Some(after_dash) = body.strip_prefix("- ") {
            push_span(&mut spans, offset + leading, offset + leading + 1, HighlightKind::Operator);
            let rest = after_dash.trim_start();
            if !rest.is_empty() {
                let rest_start = offset + leading + 2 + (after_dash.len() - rest.len());
                push_span(&mut spans, rest_start, offset + trimmed_len, HighlightKind::String);
            }
        }

        offset += line.len();
    }
    spans
}

fn find_yaml_colon(body: &str) -> Option<usize> {
    let bytes = body.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b':'
            && (idx + 1 == bytes.len() || bytes[idx + 1] == b' ' || bytes[idx + 1] == b'\t')
        {
            return Some(idx);
        }
    }
    None
}

fn lex_markdown(text: &str, start: usize, end: usize) -> Vec<HighlightSpan> {
    let mut spans = Vec::new();
    let mut offset = start;
    let mut in_fence = false;

    for line in text[start..end].split_inclusive('\n') {
        let trimmed_len = line.trim_end_matches(&['\r', '\n'][..]).len();
        let content = &line[..trimmed_len];
        let trimmed = content.trim_start();

        if trimmed.starts_with("```") {
            push_span(&mut spans, offset, offset + trimmed_len, HighlightKind::Comment);
            in_fence = !in_fence;
        } else if in_fence {
            push_span(&mut spans, offset, offset + trimmed_len, HighlightKind::String);
        } else if trimmed.starts_with('#') {
            push_span(&mut spans, offset, offset + trimmed_len, HighlightKind::ControlKeyword);
        } else if trimmed.starts_with('>') {
            push_span(&mut spans, offset, offset + trimmed_len, HighlightKind::Comment);
        } else if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
            let leading = content.len() - trimmed.len();
            push_span(&mut spans, offset + leading, offset + leading + 1, HighlightKind::Operator);
            lex_markdown_inline(&mut spans, offset + leading + 2, &content[leading + 2..]);
        } else {
            lex_markdown_inline(&mut spans, offset, content);
        }

        offset += line.len();
    }
    spans
}

fn lex_markdown_inline(spans: &mut Vec<HighlightSpan>, base: usize, line: &str) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut may_close_bracket = true;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            if let Some(close) = bytes[i + 1..].iter().position(|&b| b == b'`') {
                let end = i + 1 + close + 1;
                push_span(spans, base + i, base + end, HighlightKind::String);
                i = end;
                continue;
            }
        }
        if bytes[i] == b'[' && may_close_bracket {
            if let Some(close) = bytes[i + 1..].iter().position(|&b| b == b']') {
                let mid = i + 1 + close;
                push_span(spans, base + i, base + mid + 1, HighlightKind::Namespace);
                i = mid + 1;
                continue;
            }
            // The remaining suffix contains no closing bracket.
            may_close_bracket = false;
        }
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
}

fn classify_ident(
    language: LanguageId,
    ident: &str,
    bytes: &[u8],
    after_idx: usize,
) -> HighlightKind {
    match language {
        LanguageId::Sql => {
            let upper = ident.to_ascii_uppercase();
            if matches!(
                upper.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "OUTER"
                    | "ON"
                    | "AS"
                    | "ORDER"
                    | "BY"
                    | "GROUP"
                    | "HAVING"
                    | "LIMIT"
                    | "OFFSET"
                    | "UNION"
                    | "CASE"
                    | "WHEN"
                    | "THEN"
                    | "ELSE"
                    | "END"
                    | "RETURN"
            ) {
                return HighlightKind::ControlKeyword;
            }
            if matches!(
                upper.as_str(),
                "CREATE"
                    | "TABLE"
                    | "INDEX"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "DROP"
                    | "ALTER"
                    | "ADD"
                    | "PRIMARY"
                    | "KEY"
                    | "FOREIGN"
                    | "REFERENCES"
                    | "NOT"
                    | "AND"
                    | "OR"
                    | "IN"
                    | "IS"
                    | "LIKE"
                    | "DISTINCT"
                    | "BEGIN"
                    | "COMMIT"
                    | "ROLLBACK"
                    | "DESC"
                    | "ASC"
            ) {
                return HighlightKind::Keyword;
            }
            if matches!(upper.as_str(), "NULL" | "TRUE" | "FALSE") {
                return HighlightKind::Constant;
            }
            if matches!(
                upper.as_str(),
                "INT"
                    | "INTEGER"
                    | "BIGINT"
                    | "TEXT"
                    | "VARCHAR"
                    | "CHAR"
                    | "BOOLEAN"
                    | "BOOL"
                    | "FLOAT"
                    | "DOUBLE"
                    | "DECIMAL"
                    | "TIMESTAMP"
                    | "DATE"
                    | "UUID"
                    | "JSON"
                    | "JSONB"
                    | "BLOB"
            ) {
                return HighlightKind::Type;
            }
        }
        LanguageId::Shell => {
            if matches!(
                ident,
                "if" | "then"
                    | "else"
                    | "elif"
                    | "fi"
                    | "for"
                    | "in"
                    | "do"
                    | "done"
                    | "while"
                    | "until"
                    | "case"
                    | "esac"
                    | "return"
                    | "exit"
                    | "break"
                    | "continue"
            ) {
                return HighlightKind::ControlKeyword;
            }
            if matches!(
                ident,
                "function"
                    | "local"
                    | "export"
                    | "readonly"
                    | "declare"
                    | "unset"
                    | "set"
                    | "source"
                    | "eval"
                    | "exec"
                    | "shift"
                    | "trap"
            ) {
                return HighlightKind::Keyword;
            }
            if matches!(ident, "true" | "false") {
                return HighlightKind::Constant;
            }
            if matches!(
                ident,
                "echo"
                    | "printf"
                    | "cd"
                    | "pwd"
                    | "ls"
                    | "grep"
                    | "sed"
                    | "awk"
                    | "cat"
                    | "find"
                    | "git"
                    | "cargo"
                    | "mkdir"
                    | "rm"
                    | "cp"
                    | "mv"
                    | "chmod"
            ) {
                return HighlightKind::Function;
            }
        }
        LanguageId::Cpp => {
            if matches!(
                ident,
                "if" | "else"
                    | "for"
                    | "while"
                    | "do"
                    | "switch"
                    | "case"
                    | "default"
                    | "break"
                    | "continue"
                    | "return"
                    | "goto"
                    | "try"
                    | "catch"
                    | "throw"
                    | "co_await"
                    | "co_yield"
                    | "co_return"
            ) {
                return HighlightKind::ControlKeyword;
            }
            if matches!(
                ident,
                "class"
                    | "struct"
                    | "enum"
                    | "union"
                    | "namespace"
                    | "using"
                    | "typedef"
                    | "template"
                    | "typename"
                    | "public"
                    | "private"
                    | "protected"
                    | "virtual"
                    | "override"
                    | "final"
                    | "const"
                    | "constexpr"
                    | "consteval"
                    | "static"
                    | "extern"
                    | "inline"
                    | "auto"
                    | "void"
                    | "new"
                    | "delete"
                    | "noexcept"
                    | "explicit"
                    | "operator"
                    | "friend"
                    | "mutable"
                    | "volatile"
                    | "concept"
                    | "requires"
            ) {
                return HighlightKind::Keyword;
            }
            if matches!(
                ident,
                "int"
                    | "long"
                    | "short"
                    | "char"
                    | "bool"
                    | "float"
                    | "double"
                    | "unsigned"
                    | "signed"
                    | "size_t"
                    | "uint8_t"
                    | "uint16_t"
                    | "uint32_t"
                    | "uint64_t"
                    | "int8_t"
                    | "int16_t"
                    | "int32_t"
                    | "int64_t"
                    | "string"
                    | "vector"
            ) {
                return HighlightKind::Type;
            }
            if matches!(ident, "true" | "false" | "nullptr" | "NULL") {
                return HighlightKind::Constant;
            }
        }
        _ => {}
    }

    // Look ahead for '(' to highlight function calls.
    let mut k = after_idx;
    while k < bytes.len() && bytes[k] == b' ' {
        k += 1;
    }
    if k < bytes.len() && bytes[k] == b'(' {
        return HighlightKind::Function;
    }
    if ident.chars().next().is_some_and(char::is_uppercase) && ident.chars().any(char::is_lowercase)
    {
        return HighlightKind::Type;
    }
    if ident.len() > 1
        && ident.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    {
        return HighlightKind::Constant;
    }
    HighlightKind::Plain
}

fn push_span(spans: &mut Vec<HighlightSpan>, start: usize, end: usize, kind: HighlightKind) {
    if start < end {
        spans.push(HighlightSpan::new(start, end, kind));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_value_precedes_its_inline_comment() {
        let text = "key: value # comment";
        let spans = lex_highlight_range(LanguageId::Yaml, text, 0, text.len());
        assert!(spans.windows(2).all(|pair| pair[0].byte_end <= pair[1].byte_start));
        assert_eq!(&text[spans[2].byte_start..spans[2].byte_end], "value");
        assert_eq!(&text[spans[3].byte_start..spans[3].byte_end], "# comment");
    }
}
