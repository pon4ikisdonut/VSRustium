//! Open the editor's existing snapshot without launching another provider.
use super::{DocumentSymbolPickerState, VsrAppState};
use crate::ui::review;
use vsr_editor::EditorDocument;
use vsr_lsp::LspDocumentSymbol as Symbol;

pub(crate) fn syntax(state: &VsrAppState, doc: &EditorDocument, at: Option<usize>) -> Vec<Symbol> {
    syntax_snapshot(state, doc, at).unwrap_or_default()
}

/// Missing and empty snapshots differ. A panel must retry on the next paint
/// if the editor has not yet supplied the syntax tree for this revision.
pub(crate) fn syntax_snapshot(
    state: &VsrAppState,
    doc: &EditorDocument,
    at: Option<usize>,
) -> Option<Vec<Symbol>> {
    let b = &doc.buffer;
    let nodes = state.highlighter.cached_declarations(doc.id, doc.version, doc.language, at)?;
    Some(
        nodes
            .into_iter()
            .filter_map(|node| {
                let convert = |range: std::ops::Range<usize>| {
                    b.char_range_to_range(b.byte_to_char(range.start), b.byte_to_char(range.end))
                };
                let name =
                    b.slice_chars(b.byte_to_char(node.name.start), b.byte_to_char(node.name.end));
                if name.trim().is_empty() {
                    return None;
                }
                Some(Symbol {
                    name: review::text(&name).into_owned(),
                    kind: node.kind,
                    range: convert(node.extent),
                    selection_range: convert(node.name),
                    children: vec![],
                    detail: None,
                })
            })
            .collect(),
    )
}

impl DocumentSymbolPickerState {
    pub(crate) fn local(
        doc: &EditorDocument,
        mut symbols: Vec<Symbol>,
        selected: usize,
    ) -> Option<Self> {
        let path = doc.path.clone()?;
        symbols.get(selected)?;
        for item in &mut symbols {
            item.detail = Some(format!("Line {}", item.selection_range.start.line + 1));
        }
        Some(Self {
            request_id: 0,
            local: Some((doc.id, doc.language, selected)),
            path,
            document_version: doc.version,
            loading: false,
            symbols,
            error: None,
        })
    }
}

impl VsrAppState {
    /// Prefer the live language server. In a file without one, reuse only a
    /// matching syntax revision. Do not parse text on the quick input path.
    pub(crate) fn show_document_symbols(&mut self) {
        let local = self.active_doc().and_then(|doc| {
            let path = doc.path.as_ref()?;
            if self.remote.contains_path(path)
                || self.lsp_host.document_client(path, doc.language).is_some()
            {
                return None;
            }
            DocumentSymbolPickerState::local(doc, syntax(self, doc, None), 0)
        });
        if let Some(picker) = local {
            self.document_symbol_picker = Some(picker);
        } else {
            self.request_document_symbols();
        }
    }
}
