//! Emmet item numbers belong to the closest explicit multiplier.
use std::borrow::Cow;
use std::fmt::Write;

#[derive(Clone, Copy)]
pub(super) struct Counter {
    pub index: u32,
    pub count: u32,
}

pub(super) fn expand(mut input: &str, counter: Option<Counter>) -> Option<Cow<'_, str>> {
    let Some(counter) = counter.filter(|_| input.contains('$')) else {
        return Some(Cow::Borrowed(input));
    };
    let mut out = String::new();
    while let Some((prefix, tail)) = input.split_once('$') {
        if let Some(literal) = prefix.strip_suffix('\\') {
            out.push_str(literal);
            out.push('$');
            input = tail;
            continue;
        }
        out.push_str(prefix);
        input = tail.trim_start_matches('$');
        let width = 1 + tail.len() - input.len();
        // Keep currency amounts and numeric snippet stops literal.
        if input.starts_with(|c: char| c.is_ascii_digit()) {
            out.push_str(&"$".repeat(width));
            continue;
        }
        // A text block may immediately follow a numbered class or ID.
        // Leave embedded template expressions in text or attributes alone.
        if input.starts_with('{') && out.contains(['[', '{']) {
            return None;
        }
        let mut offset = counter.index;
        let mut base = 1u32;
        if let Some(modifier) = input.strip_prefix('@') {
            let reverse = modifier.starts_with('-');
            let number = modifier.strip_prefix('-').unwrap_or(modifier);
            if reverse {
                offset = counter.count - 1 - counter.index;
            }
            input = number.trim_start_matches(|c: char| c.is_ascii_digit());
            let digits = &number[..number.len() - input.len()];
            if !digits.is_empty() {
                base = digits.parse().ok()?;
            } else if !reverse || input.starts_with(['-', '@', '^']) {
                return None;
            }
        }
        let value = base.checked_add(offset)?;
        write!(out, "{value:0width$}").ok()?;
    }
    out.push_str(input);
    Some(Cow::Owned(out))
}

#[cfg(test)]
mod tests {
    use super::super::{expand_document, render, Cursor, EditorDocument};
    use vsr_core::{DocumentId, LanguageId};

    #[test]
    fn numbers_flow_into_children_and_restart_inside_nested_repeats() {
        assert_eq!(
            render("ul>.item$$*2>a[href='/post/$']{Запись $}", 0).unwrap(),
            concat!(
                r#"<ul><li class="item01"><a href="/post/1">Запись 1</a></li>"#,
                r#"<li class="item02"><a href="/post/2">Запись 2</a></li></ul>"#,
            ),
        );
        assert_eq!(
            render("ul>.item$#row${Item $}*2", 0).unwrap(),
            concat!(
                r#"<ul><li id="row1" class="item1">Item 1</li>"#,
                r#"<li id="row2" class="item2">Item 2</li></ul>"#,
            ),
        );
        assert_eq!(
            render("table>.r$*2>.c$*2+td{Row $}", 0).unwrap(),
            concat!(
                r#"<table><tr class="r1"><td class="c1"></td><td class="c2"></td><td>Row 1</td></tr>"#,
                r#"<tr class="r2"><td class="c1"></td><td class="c2"></td><td>Row 2</td></tr></table>"#,
            )
        );
        assert_eq!(
            render("ol>#step$@-3{№ $$@8}*3", 0).unwrap(),
            r#"<ol><li id="step5">№ 08</li><li id="step4">№ 09</li><li id="step3">№ 10</li></ol>"#
        );
        assert_eq!(
            render(r"p{Price $10, \$, $@-}*2", 0).unwrap(),
            "<p>Price $10, $, 2</p><p>Price $10, $, 1</p>"
        );
    }

    #[test]
    fn numbered_expansion_is_bounded_and_atomic() {
        for abbr in [
            "li.item$@*3",
            "li.item$@--*3",
            "li.item$@4294967295*2",
            "a[href='${name}']*2",
            &format!("li{{{}$}}*2", "Ж".repeat(253)),
            "li#n$*101",
            "ul>.item$*100>p{Текст $}*100",
            "div*100>div*100>div*100>div*100>div*100",
            "div+img*3>span{item $}",
            &format!("{}li.item$*2", "ul>".repeat(25)),
        ] {
            let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Html, abbr);
            doc.cursors = vec![Cursor::collapsed(abbr.chars().count())];
            assert!(!expand_document(&mut doc), "{abbr}");
            assert_eq!(doc.buffer.text(), abbr);
            assert!(!doc.undo());
        }
        assert!(render(&format!("{}li.item$*2", "ul>".repeat(24)), 0).is_some());
        assert!(render("li.item$*100", 0).unwrap().ends_with(r#"<li class="item100"></li>"#));
        // 9 × 4 bytes plus 100 × (7 + 72 × 9) bytes.
        assert_eq!(render("br*9+p*100>p{$$}*72", 0).unwrap().len(), 65536);
        assert!(render("br*10+p*100>p{$$}*72", 0).is_none());
    }
}
