//! Lossless edits to the folders array of an already parsed JSONC document.

use crate::jsonc::{array_layout, member_range};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{borrow::Cow, ops::Range};

const UNSAFE_EDIT: &str = "Cannot safely edit workspace folders";

struct Slot<'a> {
    leading: &'a str,
    object: &'a str,
    before_comma: &'a str,
    comma: bool,
    // Only relative paths can need rebasing. Absolute URI tokens stay intact.
    path: Option<Range<usize>>,
    name: Option<Range<usize>>,
}

impl<'a> Slot<'a> {
    // Only touch changed scalar values. In particular, an escaped key or an
    // equivalent spelling of an unchanged path must survive byte for byte.
    fn edit(&self, before: &Value, after: &Value) -> Cow<'a, str> {
        if before == after {
            return Cow::Borrowed(self.object);
        }
        let mut text = self.object.to_owned();
        let mut edits = Vec::new();
        if let Some(path) = self.path.as_ref().filter(|_| before["path"] != after["path"]) {
            edits.push((path.clone(), after["path"].to_string()));
        }
        if before.get("name") != after.get("name") {
            let label = after["name"].to_string();
            if let Some(name) = &self.name {
                edits.push((name.clone(), label));
            } else {
                // Insert before the first member and its comments. Copy only
                // the initial whitespace, including any existing CRLF.
                let rest = &self.object[1..];
                let space = &rest[..rest.len() - rest.trim_start().len()];
                let colon = if space.is_empty() { ":" } else { ": " };
                edits.push((1..1, format!(r#"{space}"name"{colon}{label},"#)));
            }
        }
        edits.sort_unstable_by_key(|(range, _)| std::cmp::Reverse(range.start));
        for (range, value) in edits {
            text.replace_range(range, &value);
        }
        Cow::Owned(text)
    }
}

pub(super) struct Layout<'a> {
    head: &'a str,
    slots: Vec<Slot<'a>>,
    trailing: &'a str,
    tail: &'a str,
}

impl<'a> Layout<'a> {
    pub(super) fn parse(source: &'a str, count: usize) -> Result<Self> {
        let span = member_range(source, "folders")?.context("Expected folders array")?;
        let array = &source[span.clone()];
        let layout = array_layout(array)?;
        ensure!(layout.items.len() == count, UNSAFE_EDIT);
        let mut cursor = layout.open + 1;
        let mut slots = Vec::with_capacity(count);
        for item in layout.items {
            let range = item.value;
            let object = &array[range.clone()];
            ensure!(object.starts_with('{'), "Expected a workspace folder object");
            let end = item.comma.unwrap_or(range.end);
            // serde_json collapses duplicate keys, including escaped spellings.
            let path = member_range(object, "path")?;
            let uri = member_range(object, "uri")?;
            ensure!(path.is_some() != uri.is_some(), "Expected exactly one of path or uri");
            slots.push(Slot {
                leading: &array[cursor..range.start],
                object,
                before_comma: &array[range.end..end],
                comma: item.comma.is_some(),
                path,
                name: member_range(object, "name")?,
            });
            cursor = item.comma.map_or(range.end, |comma| comma + 1);
        }
        Ok(Self {
            head: &source[..span.start + layout.open + 1],
            slots,
            trailing: &array[cursor..layout.close],
            tail: &source[span.start + layout.close..],
        })
    }

    fn separator(&self) -> String {
        for slot in self.slots.iter().rev() {
            if let Some((line, indent)) = slot.leading.rsplit_once('\n') {
                let eol = if line.ends_with('\r') { "\r\n" } else { "\n" };
                let indent = &indent[..indent.len() - indent.trim_start().len()];
                return format!("{eol}{indent}");
            }
        }
        if self.trailing.contains('\n') {
            return if self.trailing.contains("\r\n") { "\r\n" } else { "\n" }.into();
        }
        if self.slots.iter().any(|s| !s.leading.is_empty()) {
            return " ".into();
        }
        String::new()
    }

    // The source indices belong to canonical roots, never display names or
    // positions. Array-level comments stay in their original order. A removed
    // root takes its complete object, including private comments, with it.
    pub(super) fn render(
        &self,
        old: &[Value],
        next: &[Value],
        origins: &[Option<usize>],
    ) -> Result<String> {
        ensure!(old.len() == self.slots.len() && next.len() == origins.len(), UNSAFE_EDIT);
        let mut keep = vec![false; old.len()];
        let mut bodies = Vec::with_capacity(next.len());
        for (&origin, value) in origins.iter().zip(next) {
            let body = if let Some(i) = origin {
                ensure!(i < old.len() && !keep[i], UNSAFE_EDIT);
                keep[i] = true;
                self.slots[i].edit(&old[i], value)
            } else {
                Cow::Owned(value.to_string())
            };
            bodies.push(body);
        }

        let trailing_comma = self.slots.last().is_some_and(|s| s.comma);
        let mut bodies = bodies.into_iter().peekable();
        let mut out = self.head.to_owned();
        for (slot, keep) in self.slots.iter().zip(keep) {
            if !keep {
                for trivia in [slot.leading, slot.before_comma] {
                    if !trivia.trim().is_empty() {
                        out.push_str(trivia);
                    }
                }
                continue;
            }
            out.push_str(slot.leading);
            out.push_str(&bodies.next().context(UNSAFE_EDIT)?);
            out.push_str(slot.before_comma);
            if bodies.peek().is_some() || trailing_comma {
                out.push(',');
            }
        }
        let mut trailing = self.trailing;
        if bodies.peek().is_some() {
            // Leave end-of-line comments on the previous root. The separator
            // must include a newline after a trailing // comment.
            let comments = trailing.trim_end();
            out.push_str(comments);
            trailing = &trailing[comments.len()..];
            let separator = self.separator();
            while let Some(body) = bodies.next() {
                out.push_str(&separator);
                out.push_str(&body);
                if bodies.peek().is_some() || trailing_comma {
                    out.push(',');
                }
            }
        }
        out.push_str(trailing);
        out.push_str(self.tail);
        Ok(out)
    }
}
