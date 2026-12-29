//! A whole-line paste needs evidence from this window's most recent copy.
//! Never read the system clipboard to check it, or retain the copied text.

use egui::{Context, Event, Id, Modifiers, OutputCommand};
use sha2::{Digest, Sha256};
use vsr_editor::{normalize_line_endings, Cursor, EditGroup, EditOp, EditorDocument};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
struct LineCopy {
    digest: [u8; 32],
    pending: Option<usize>,
}

fn slot() -> Id {
    Id::new("editor-line-copy")
}

pub(crate) fn forget_line_copy(ctx: &Context) {
    ctx.data_mut(|d| d.remove::<LineCopy>(slot()));
}

fn unfocused(ctx: &Context) -> bool {
    ctx.input(|i| !i.focused || i.events.contains(&Event::WindowFocused(false)))
}

// egui-winit can normalize a trailing CRLF to LF. Hash the terminator too,
// so the same words copied without a line break always paste literally.
fn fingerprint(text: &str) -> [u8; 32] {
    if let Some(line) = text.strip_suffix("\r\n") {
        Sha256::new().chain_update(line).chain_update(b"\n").finalize().into()
    } else {
        Sha256::digest(text).into()
    }
}

fn remember(ctx: &Context, text: String) {
    let marker =
        LineCopy { digest: fingerprint(&text), pending: Some(ctx.output(|o| o.commands.len())) };
    ctx.copy_text(text);
    let install = ctx.data_mut(|d| {
        d.insert_temp(slot(), marker);
        let installed = d.get_temp::<bool>(slot()).is_some();
        d.insert_temp(slot(), true);
        !installed
    });
    if install {
        ctx.on_end_pass("editor line clipboard", std::sync::Arc::new(observe_outputs));
    }
}

fn observe_outputs(ctx: &Context) {
    let Some(mut marker) = ctx.data(|d| d.get_temp::<LineCopy>(slot())) else { return };
    // TextEdit and other widgets also write via egui. Ignore only the
    // specific CopyText command issued by the originating editor.
    let own = marker.pending.take();
    if unfocused(ctx)
        || ctx.output(|o| {
            o.commands
                .iter()
                .skip(own.map_or(0, |i| i + 1))
                .any(|cmd| matches!(cmd, OutputCommand::CopyText(_) | OutputCommand::CopyImage(_)))
        })
    {
        forget_line_copy(ctx);
    } else if own.is_some() {
        ctx.data_mut(|d| d.insert_temp(slot(), marker));
    }
}

pub(super) fn copy(
    ctx: &Context,
    doc: &mut EditorDocument,
    cut: bool,
    enabled: bool,
    mods: Modifiers,
) {
    if let Some(selected) = super::selected_text(doc) {
        forget_line_copy(ctx);
        ctx.copy_text(selected);
        if cut {
            doc.delete_selections();
        }
        return;
    }
    // Avoid turning AltGr input or a shifted shortcut into an implicit cut.
    if !enabled || doc.cursors.len() != 1 || mods.alt || mods.shift || unfocused(ctx) {
        return;
    }
    let row = doc.cursor_position().line;
    let Some(slice) = doc.buffer.line_slice(row) else { return };
    let mut text = slice.to_string();
    if row + 1 == doc.buffer.len_lines() {
        // Even a final unterminated or empty row is a whole line on paste.
        text.push_str(doc.buffer.line_ending().as_str());
    }
    remember(ctx, text);
    if cut {
        doc.delete_lines();
    }
}

fn recognized(ctx: &Context, text: &str, enabled: bool) -> bool {
    let Some(marker) = ctx.data(|d| d.get_temp::<LineCopy>(slot())) else { return false };
    // Include all row separators recognized by the editor's Rope.
    if !enabled
        || unfocused(ctx)
        || !text.ends_with(['\n', '\r', '\x0b', '\x0c', '\u{85}', '\u{2028}', '\u{2029}'])
        || marker.digest != fingerprint(text)
    {
        forget_line_copy(ctx);
        return false;
    }
    true
}

pub(super) fn paste(ctx: &Context, doc: &mut EditorDocument, text: &str, enabled: bool) {
    if recognized(ctx, text, enabled)
        && doc.cursors.len() == 1
        && doc.primary_cursor().is_collapsed()
    {
        let start = doc.buffer.line_to_char(doc.cursor_position().line);
        let line = normalize_line_endings(text, doc.buffer.line_ending());
        let after = Cursor::collapsed(doc.primary_cursor().head + line.chars().count());
        doc.apply_ops(vec![EditOp::insert(start, line)], vec![after], EditGroup::Paste);
    } else {
        doc.paste_text(text);
    }
}
