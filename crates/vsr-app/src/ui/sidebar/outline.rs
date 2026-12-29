//! Use the same cached syntax as breadcrumbs when there is no language server.
//! Syntax positions are Unicode scalars. Only the server returns UTF-16.
use super::{
    outline_glyph, panel_message, panel_row, panel_rows, release_explorer, PanelData, Ui,
    VsrAppState,
};
use crate::state::document_symbols::syntax_snapshot;
use egui::Id;
use vsr_lsp::LspDocumentSymbol as Symbol;

type Rows = PanelData<(usize, Symbol)>;

pub(super) enum Positions {
    Editor,
    Utf16,
}

fn nested_rows(symbols: Vec<Symbol>) -> Vec<(usize, Symbol)> {
    // The bounded syntax walk is in pre-order. A containing declaration is
    // always earlier in this list, even if some ancestors are anonymous.
    let mut ancestors: Vec<vsr_core::Range> = Vec::new();
    let mut rows = Vec::with_capacity(symbols.len());
    for symbol in symbols {
        let span = symbol.range;
        while ancestors
            .last()
            .is_some_and(|p| p.start > span.start || span.end > p.end || *p == span)
        {
            ancestors.pop();
        }
        rows.push((ancestors.len(), symbol));
        ancestors.push(span);
    }
    rows
}

fn local(state: &VsrAppState, ui: &Ui) -> Option<(Id, Rows)> {
    let doc = state.active_doc()?;
    let path = doc.path.as_ref()?;
    if state.remote.contains_path(path) {
        return None;
    }
    let key = Id::new(("local-outline", doc.id, doc.version, doc.language, path));
    // Reuse the panel's one slot, dropping any previous server request.
    let id = ui.id().with("data");
    if let Some((old, rows)) = ui.data(|d| d.get_temp::<(Id, Rows)>(id)) {
        if old == key {
            return Some((key, rows));
        }
    }
    let symbols = syntax_snapshot(state, doc, None)?;
    let rows = Rows::new(std::sync::OnceLock::from(Ok(nested_rows(symbols))));
    ui.data_mut(|d| d.insert_temp(id, (key, rows.clone())));
    Some((key, rows))
}

pub(super) fn show_local(state: &mut VsrAppState, ui: &mut Ui) {
    if let Some((key, data)) = local(state, ui) {
        show_rows(state, ui, key, &data, Positions::Editor);
    } else {
        panel_message(ui, "No symbol provider is available for this file.");
    }
}

pub(super) fn show_rows(
    state: &mut VsrAppState,
    ui: &mut Ui,
    key: Id,
    data: &Rows,
    positions: Positions,
) {
    let Some(doc) = state.active_doc() else { return };
    let mut jump = None;
    panel_rows(ui, data, "No symbols found in this file.", |ui, (depth, symbol)| {
        let glyph = outline_glyph(symbol.kind);
        let id = ui.next_auto_id().with((key, symbol.selection_range));
        if panel_row(ui, &state.palette, *depth, glyph, &symbol.name, Some(id)).clicked() {
            let at = symbol.selection_range.start;
            jump = match positions {
                Positions::Editor => Some(at),
                Positions::Utf16 => crate::lsp_host::position_from_lsp(&doc.buffer, at),
            };
        }
    });
    if let Some(pos) = jump {
        release_explorer(state, ui.ctx());
        state.terminal_focused = false;
        // The document is already open. Avoid opening a replacement path or
        // dropping a draft if the underlying file has disappeared.
        state.jump_to(state.active_tab, pos);
    }
}
