//! Strict, flat subset for explicitly invoked extension commands. The
//! general snippet parser also accepts variables and recovers malformed
//! syntax as literal text. Neither behavior is appropriate across IPC.
use super::{boundary, MAX_EDITOR_BYTES};
use crate::{snippets, VsrAppState};
use anyhow::{bail, ensure, Context, Result};
use std::collections::BTreeSet;
use vsr_config::SnippetContext;

const MAX_SOURCE: usize = 8192;
const MAX_EXPANDED: usize = 64 * 1024;
const MAX_FIELDS: usize = 64;

/// Return only the rendered snippet and UTF-16 coordinates relative to
/// the snapshot the command already owns. Never resend the document.
#[derive(Debug, serde::Serialize)]
pub(in crate::host) struct Inserted {
    start: usize,
    end: usize,
    text: String,
    selection: (usize, usize),
    version: u64,
    dirty: bool,
}

fn validate(body: &str) -> Result<()> {
    ensure!(!body.is_empty() && body.len() <= MAX_SOURCE, "Invalid snippet length");
    ensure!(
        !body.chars().any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r')),
        "Invalid control character"
    );
    let mut chars = body.chars().peekable();
    let mut seen = BTreeSet::new();
    let mut fields = 0;
    let mut placeholder = false;
    while let Some(c) = chars.next() {
        if c == '\\' {
            ensure!(matches!(chars.next(), Some('\\' | '$' | '}')), "Unsupported snippet escape");
        } else if placeholder {
            ensure!(!matches!(c, '$' | '{'), "Nested fields are unsupported");
            placeholder = c != '}';
        } else if c == '$' {
            fields += 1;
            ensure!(fields <= MAX_FIELDS, "Too many snippet fields");
            let braces = chars.next_if_eq(&'{').is_some();
            let mut index =
                chars.next().and_then(|c| c.to_digit(10)).context("Expected a numeric tabstop")?;
            while let Some(c) = chars.next_if(char::is_ascii_digit) {
                ensure!((1..100).contains(&index), "Invalid tabstop number");
                index = index * 10 + c.to_digit(10).unwrap();
            }
            let first = seen.insert(index);
            ensure!(first || index != 0, "Duplicate final tabstop");
            if braces {
                match chars.next() {
                    Some('}') => {}
                    Some(':') if first && index > 0 => placeholder = true,
                    _ => bail!("Expected a tabstop or one initial text placeholder"),
                }
            }
        }
    }
    ensure!(!placeholder, "Unclosed snippet placeholder");
    Ok(())
}

pub(super) fn insert(
    state: &mut VsrAppState,
    body: &str,
    range: Option<(usize, usize)>,
) -> Result<Inserted> {
    validate(body)?;
    let tab = state.active_tab.context("No active tab")?;
    let doc = state.active_doc_mut().context("No active document")?;
    ensure!(doc.cursors.len() == 1, "Expected one selection");
    let (start, end) = range.unwrap_or_else(|| doc.primary_cursor().range());
    boundary(&doc.buffer, start)?;
    boundary(&doc.buffer, end)?;
    ensure!(start <= end, "Reversed snippet range");
    let expansion = snippets::expand_body(body, &SnippetContext::default(), doc.line_ending())
        .context("Invalid snippet expansion")?;
    let text = &expansion.text;
    let old_text = doc.buffer.slice_chars(start, end);
    ensure!(
        !text.is_empty()
            && text.len() <= MAX_EXPANDED
            && doc.buffer.len_bytes() - old_text.len() + text.len() <= MAX_EDITOR_BYTES,
        "Invalid snippet result size"
    );
    // A leading LF after a standalone CR would put a leading tabstop
    // between the two halves of the newly formed CRLF.
    ensure!(
        !(start > 0 && doc.buffer.char_at(start - 1) == Some('\r') && text.starts_with('\n')),
        "Snippet joins a CRLF"
    );
    let replaced =
        (doc.buffer.rope().char_to_utf16_cu(start), doc.buffer.rope().char_to_utf16_cu(end));
    let inserted = text.clone();
    let session = snippets::apply_prepared(doc, tab, start, old_text, expansion)
        .context("Invalid snippet location")?;
    doc.history.break_coalesce();
    let cursor = doc.primary_cursor();
    let rope = doc.buffer.rope();
    let result = Inserted {
        start: replaced.0,
        end: replaced.1,
        text: inserted,
        selection: (rope.char_to_utf16_cu(cursor.anchor), rope.char_to_utf16_cu(cursor.head)),
        version: doc.version,
        dirty: doc.is_dirty(),
    };
    state.snippet_session = (!session.tabstops.is_empty()).then_some(session);
    Ok(result)
}
