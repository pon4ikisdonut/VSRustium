//! Expand one shorthand at a declaration boundary. No Tab handling or snippet state.
use vsr_editor::{EditOp, TextBuffer};

#[cfg(test)]
mod tests;

const MAX_DOCUMENT_BYTES: usize = 2 * 1024 * 1024;
const MAX_ABBR_BYTES: usize = 64;
const MAX_DEPTH: usize = 64;

fn space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n' | '\x0c')
}

pub(super) fn edit(buffer: &TextBuffer, head: usize) -> Option<(EditOp, usize)> {
    // Look back to the start of the file: a truncated prefix may hide an open comment.
    if buffer.len_bytes() > MAX_DOCUMENT_BYTES {
        return None;
    }
    let source = buffer.text();
    let (left, right) = source.split_at(buffer.char_to_byte(head));
    let before = left.strip_suffix(';').unwrap_or(left);
    let abbr = before.rsplit(|c| space(c) || matches!(c, '{' | ';' | '}')).next()?;
    if abbr.len() > MAX_ABBR_BYTES || !abbr.is_ascii() {
        return None;
    }
    let mut text = render(abbr)?;
    let prefix = &before[..before.len() - abbr.len()];
    let tail = right.trim_start_matches(space);
    let past_semicolon = before.len() != left.len();
    let standalone = prefix.trim_matches(space).is_empty();
    if standalone {
        let rest = if past_semicolon { tail } else { tail.strip_prefix(';').unwrap_or(tail) };
        if !rest.trim_matches(space).is_empty() {
            return None;
        }
    } else {
        declaration_slot(prefix)?;
    }

    // Only the ASCII shorthand is replaced. Reuse an existing semicolon on either side
    // of the caret and put the caret after it, preserving the original whitespace.
    let skip = if past_semicolon {
        1
    } else if tail.starts_with(';') {
        right.len() - tail.len() + 1
    } else if tail.is_empty() || tail.starts_with('}') {
        text.push(';');
        0
    } else {
        return None;
    };
    let start = head - usize::from(past_semicolon) - abbr.len();
    let caret = start + text.len() + skip;
    Some((EditOp::new(start, abbr, text), caret))
}

// Recognize an empty slot after a rule opener, nested rule or terminated declaration.
// At-rule preludes, selectors, functions and unfinished values are not edit targets.
fn declaration_slot(prefix: &str) -> Option<()> {
    let mut input = prefix.char_indices().peekable();
    let mut rules = Vec::new();
    let mut groups = Vec::new();
    let mut start = None;
    while let Some((i, c)) = input.next() {
        if space(c) {
            continue;
        }
        if c == '/' && input.next_if(|&(_, ch)| ch == '*').is_some() {
            loop {
                if input.next()?.1 == '*' && input.next_if(|&(_, ch)| ch == '/').is_some() {
                    break;
                }
            }
            continue;
        }
        // SCSS and Less share the editor's CSS language ID.
        if c == '/' && groups.is_empty() && input.next_if(|&(_, ch)| ch == '/').is_some() {
            input.find(|&(_, ch)| matches!(ch, '\r' | '\n'))?;
            continue;
        }
        let first = *start.get_or_insert(i);
        match c {
            '"' | '\'' => loop {
                match input.next()?.1 {
                    '\\' => {
                        input.next()?;
                    }
                    q if q == c => break,
                    _ => {}
                }
            },
            '\\' => {
                input.next()?;
            }
            '(' => groups.push(')'),
            '[' => groups.push(']'),
            ')' | ']' => {
                if groups.pop()? != c {
                    return None;
                }
            }
            '{' | '}' if !groups.is_empty() => return None,
            '{' => {
                let selector = &prefix[first..i];
                if selector.is_empty() || selector.starts_with("--") {
                    return None;
                }
                rules.push(!selector.starts_with('@'));
                start = None;
            }
            '}' => {
                rules.pop()?;
                start = None;
            }
            ';' if groups.is_empty() => start = None,
            _ => {}
        }
        if rules.len() + groups.len() > MAX_DEPTH {
            return None;
        }
    }
    (start.is_none() && groups.is_empty() && rules.last() == Some(&true)).then_some(())
}

fn render(abbr: &str) -> Option<String> {
    let keyword = match abbr {
        "d:f" | "df" => "display: flex",
        "d:ib" | "dib" => "display: inline-block",
        "d:b" | "db" => "display: block",
        "d:n" | "dn" => "display: none",
        "d:g" | "dg" => "display: grid",
        "pos:a" | "posa" => "position: absolute",
        "pos:r" | "posr" => "position: relative",
        "pos:f" | "posf" => "position: fixed",
        "m:a" | "ma" => "margin: auto",
        _ => return value(abbr),
    };
    Some(keyword.to_owned())
}

fn value(abbr: &str) -> Option<String> {
    let (name, raw) = abbr.split_at(abbr.find(|c: char| !c.is_ascii_lowercase())?);
    let property = match name {
        "m" => "margin",
        "mt" => "margin-top",
        "mr" => "margin-right",
        "mb" => "margin-bottom",
        "ml" => "margin-left",
        "p" => "padding",
        "pt" => "padding-top",
        "pr" => "padding-right",
        "pb" => "padding-bottom",
        "pl" => "padding-left",
        "w" => "width",
        "h" => "height",
        "t" => "top",
        "r" => "right",
        "b" => "bottom",
        "l" => "left",
        "fz" => "font-size",
        "lh" => "line-height",
        "op" => "opacity",
        "z" => "z-index",
        "bgc" => "background-color",
        "c" => "color",
        _ => return None,
    };
    if matches!(name, "c" | "bgc") {
        let hex = raw.strip_prefix('#')?;
        return (matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| format!("{property}: {raw}"));
    }

    let mut text = format!("{property}:");
    let mut rest = raw;
    let count = if matches!(name, "m" | "p") { 4 } else { 1 };
    for _ in 0..count {
        let (part, tail) = number(name, rest)?;
        text.push(' ');
        text.push_str(&part);
        if tail.is_empty() {
            return Some(text);
        }
        // One dash separates values. A second dash starts a negative value.
        rest = tail.strip_prefix('-')?;
    }
    None
}

fn number<'a>(name: &str, raw: &'a str) -> Option<(String, &'a str)> {
    let negative = raw.starts_with('-');
    if negative && !matches!(name, "m" | "mt" | "mr" | "mb" | "ml" | "t" | "r" | "b" | "l" | "z") {
        return None;
    }
    let unsigned = raw.strip_prefix('-').unwrap_or(raw);
    let end = unsigned.find('-').unwrap_or(unsigned.len());
    let part = &unsigned[..end];
    let (digits, suffix) =
        part.split_at(part.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(end));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if digits.is_empty() || digits.ends_with('.') || fraction.contains('.') || digits.len() > 12 {
        return None;
    }
    let zero = digits.bytes().all(|b| matches!(b, b'0' | b'.'));
    let unit = match (name, suffix) {
        ("op" | "z" | "lh", "") => "",
        ("op" | "z", _) => return None,
        (_, "") if zero => "",
        (_, "") if !fraction.is_empty() => "em",
        (_, "") => "px",
        (_, "p" | "%") => "%",
        (_, "e") => "em",
        (_, "r") => "rem",
        (_, "px" | "em" | "rem" | "vw" | "vh" | "vmin" | "vmax" | "ch" | "ex") => suffix,
        _ => return None,
    };
    if (name == "z" && !fraction.is_empty()) || (name == "op" && digits.parse::<f64>().ok()? > 1.0)
    {
        return None;
    }
    let sign = if negative && !zero { "-" } else { "" };
    let lead = if whole.is_empty() { "0" } else { "" };
    Some((format!("{sign}{lead}{digits}{unit}"), &unsigned[end..]))
}
