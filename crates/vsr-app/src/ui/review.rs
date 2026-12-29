//! Display helpers only. Keep the unmodified path, selection or edit for the action.
use std::borrow::Cow;

fn hidden(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Show the exact code point without allowing it to reorder a label or add a line.
pub(crate) fn text(input: &str) -> Cow<'_, str> {
    escape(input, hidden)
}

/// Keep the line layout and indentation of code in an execution prompt.
/// The interpreter receives the original input, never this display copy.
pub(crate) fn code(input: &str) -> Cow<'_, str> {
    escape(input, |ch| !matches!(ch, '\n' | '\t') && hidden(ch))
}

fn escape(input: &str, mask: impl Fn(char) -> bool) -> Cow<'_, str> {
    let Some(start) = input.find(&mask) else { return Cow::Borrowed(input) };
    let mut out = String::with_capacity(input.len());
    out.push_str(&input[..start]);
    for ch in input[start..].chars() {
        if mask(ch) {
            out.extend(ch.escape_unicode());
        } else {
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

/// Preserve Git's character limit and one-character placeholder, including
/// for callers that compare the bounded string with the original input.
pub(crate) fn visible(input: &str, max: usize) -> String {
    let mut chars = input.chars();
    let mut text: String =
        chars.by_ref().take(max).map(|ch| if hidden(ch) { '�' } else { ch }).collect();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_reviews_keep_indentation_but_expose_hidden_code_points() {
        let plain = "if True:\n\tprint('Пример 🌍')\n";
        assert!(matches!(code(plain), Cow::Borrowed(_)));
        let source = "x = 0\r\n# test\u{202e}\n\tprint(x)\u{7}";
        assert_eq!(code(source), "x = 0\\u{d}\n# test\\u{202e}\n\tprint(x)\\u{7}");
    }

    #[test]
    fn review_escapes_control_and_direction_marks_only() {
        let plain = "Путь/雪/العربية/עברית/👩‍💻/e\u{301}/Ω";
        assert!(matches!(text(plain), Cow::Borrowed(value) if value == plain));
        assert_eq!(text("雪\nx\u{202e}.rs"), r"雪\u{a}x\u{202e}.rs");
        for ch in ('\0'..='\u{1f}')
            .chain('\u{7f}'..='\u{9f}')
            .chain(['\u{061c}', '\u{200e}', '\u{200f}'])
            .chain('\u{2028}'..='\u{202e}')
            .chain('\u{2066}'..='\u{2069}')
        {
            let raw = format!("ф{ch}雪");
            assert_eq!(text(&raw), format!("ф{}雪", ch.escape_unicode()));
            assert_eq!(visible(&raw, 3), "ф�雪");
            assert_eq!(visible(&raw, 2), "ф�…");
        }
    }
}
