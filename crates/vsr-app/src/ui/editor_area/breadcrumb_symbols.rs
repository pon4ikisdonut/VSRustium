//! Symbol breadcrumbs only read the editor's existing syntax or Outline
//! snapshot. Activating one opens Quick Input on that same buffer revision.
use super::{icons, pos2, vec2, Arc, FontId, Rect, Sense, TabContent, Ui, VsrAppState};
use crate::state::DocumentSymbolPickerState;
use crate::ui::{review, sidebar};
use egui::text::{LayoutJob, TextWrapping};
use vsr_core::Position;
use vsr_editor::EditorDocument;
use vsr_lsp::LspDocumentSymbol as Symbol;
use vsr_syntax::highlighter::MAX_DECLARATIONS;

fn syntax(state: &VsrAppState, doc: &EditorDocument, at: Option<usize>) -> Vec<Symbol> {
    let b = &doc.buffer;
    let Some(nodes) = state.highlighter.cached_declarations(doc.id, doc.version, doc.language, at)
    else {
        return vec![];
    };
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
        .collect()
}

fn outline(state: &VsrAppState, ui: &Ui, doc: &EditorDocument) -> Option<Arc<Vec<Symbol>>> {
    type Converted = (std::sync::Weak<sidebar::OutlineRows>, Arc<Vec<Symbol>>);
    let data = sidebar::cached_outline(state, ui, doc)?;
    let rows = data.get()?.as_ref().ok()?;
    let key = Arc::downgrade(&data);
    let id = egui::Id::new("breadcrumb-outline-positions");
    if let Some((old, symbols)) = ui.data(|d| d.get_temp::<Converted>(id)) {
        if old.ptr_eq(&key) {
            return Some(symbols);
        }
    }
    // Outline is already flat. Convert valid UTF-16 ranges only once per revision.
    let symbols = Arc::new(convert_outline(doc, rows));
    ui.data_mut(|d| d.insert_temp(id, (key, symbols.clone())));
    Some(symbols)
}

fn convert_outline(doc: &EditorDocument, rows: &[(usize, Symbol)]) -> Vec<Symbol> {
    rows.iter()
        .take(MAX_DECLARATIONS)
        .filter_map(|(_, symbol)| {
            if symbol.name.len() > 512 || symbol.name.trim().is_empty() {
                return None;
            }
            let range = crate::lsp_host::range_from_lsp(&doc.buffer, symbol.range)?;
            let selection_range =
                crate::lsp_host::range_from_lsp(&doc.buffer, symbol.selection_range)?;
            if range.start > selection_range.start || selection_range.end > range.end {
                return None;
            }
            Some(Symbol {
                name: review::text(&symbol.name).into_owned(),
                kind: symbol.kind,
                range,
                selection_range,
                children: vec![],
                detail: None,
            })
        })
        .collect()
}

#[test]
fn breadcrumb_outline_converts_utf16_and_rejects_invalid_or_unrelated_ranges() {
    use vsr_core::{DocumentId, LanguageId, Range};
    let doc = EditorDocument::from_text(
        DocumentId::new(1),
        None,
        LanguageId::PlainText,
        "😀 parent\r\n  child\r\nother",
    );
    let pos = Position::new;
    let item = |name: &str, range: Range, start| {
        (
            0,
            Symbol {
                name: name.into(),
                range,
                selection_range: Range::empty_at(start),
                children: vec![],
                detail: None,
                kind: 12,
            },
        )
    };
    let parent = Range::new(pos(0, 0), pos(1, 7));
    let rows = [
        item("chi\u{202e}ld", Range::new(pos(1, 2), pos(1, 7)), pos(1, 2)),
        item("split surrogate", parent, pos(0, 1)),
        item("outside", parent, pos(2, 0)),
        item("parent", parent, pos(0, 3)),
        item("other", Range::new(pos(2, 0), pos(2, 5)), pos(2, 0)),
    ];
    let symbols = convert_outline(&doc, &rows);
    assert_eq!(symbols.len(), 3);
    let chain = enclosing(&symbols, pos(1, 4));
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[0].name, "parent");
    assert_eq!(chain[0].selection_range.start, pos(0, 2));
    assert_eq!(chain[1].name, "chi\\u{202e}ld");
    assert!(enclosing(&symbols, pos(1, 7)).is_empty());
}

fn enclosing(symbols: &[Symbol], at: Position) -> Vec<Symbol> {
    let mut list: Vec<_> =
        symbols.iter().filter(|s| s.range.start <= at && at < s.range.end).collect();
    list.sort_by_key(|s| (s.range.start, std::cmp::Reverse(s.range.end)));
    let mut path = Vec::<Symbol>::new();
    for symbol in list {
        if path.last().is_none_or(|parent| {
            parent.range != symbol.range && symbol.range.end <= parent.range.end
        }) {
            path.push(symbol.clone());
        }
    }
    path
}

#[derive(Default)]
pub(super) struct Trail {
    pub width: f32,
    parts: Vec<(Symbol, Arc<egui::Galley>)>,
    outline: Option<Arc<Vec<Symbol>>>,
    icons: bool,
    with_file: bool,
}

pub(super) fn layout(state: &VsrAppState, ui: &Ui, index: usize, with_file: bool) -> Trail {
    let extra = &state.settings.extra;
    let mode = extra.get("breadcrumbs.symbolPath").and_then(|v| v.as_str());
    let width = (ui.available_width() - 20.).floor();
    if mode == Some("off") || width < if with_file { 100. } else { 28. } {
        return Trail::default();
    }
    let TabContent::Editor(doc) = &state.tabs[index].content else { return Trail::default() };
    let b = &doc.buffer;
    let mut head = doc.primary_cursor().head;
    if head > 0
        && matches!(b.char_at(head), None | Some('\r' | '\n'))
        && !matches!(b.char_at(head - 1), Some('\r' | '\n'))
    {
        head -= 1;
    }
    let mut chain = syntax(state, doc, Some(b.char_to_byte(head)));
    let mut trail = Trail {
        with_file,
        icons: width >= 148.
            && extra.get("breadcrumbs.icons").and_then(|v| v.as_bool()) != Some(false),
        ..Default::default()
    };
    if chain.is_empty() {
        // The strip paints before the editor updates its tree. Give a new
        // revision one follow-up frame, even in an unfocused split pane.
        let revision = egui::Id::new((doc.id, doc.version, doc.language));
        let key = ui.id().with("breadcrumb-revision");
        if ui.data_mut(|d| d.get_temp_mut_or_default::<Option<egui::Id>>(key).replace(revision))
            != Some(revision)
        {
            ui.ctx().request_repaint();
        }
        trail.outline = outline(state, ui, doc);
        if let Some(symbols) = &trail.outline {
            chain = enclosing(symbols, b.char_to_pos(head));
        }
    }
    if chain.is_empty() {
        return trail;
    }
    let font = FontId::proportional(13.);
    let fg = state.palette.breadcrumb_fg;
    let mut space = width;
    if let Some(name) = doc.path.as_ref().and_then(|p| p.file_name()).filter(|_| with_file) {
        let leaf =
            ui.painter().layout_no_wrap(name.to_string_lossy().into_owned(), font.clone(), fg);
        space -= (leaf.size().x.ceil() + 22.).min((width * 0.48).ceil());
    }
    // The innermost symbol and filename win over ancestors in narrow splits.
    for symbol in chain.into_iter().rev() {
        let separator = if with_file || !trail.parts.is_empty() { 16. } else { 0. };
        let padding = separator + if trail.icons { 22. } else { 4. };
        let mut job = LayoutJob::simple_singleline(symbol.name.clone(), font.clone(), fg);
        if trail.parts.is_empty() {
            job.wrap = TextWrapping::truncate_at_width((space - padding).max(1.));
        }
        let label = ui.painter().layout_job(job);
        let size = label.size().x.ceil() + padding;
        if size > space {
            break;
        }
        trail.parts.push((symbol, label));
        trail.width += size;
        space -= size;
        if mode == Some("last") {
            break;
        }
    }
    trail
}

impl Trail {
    pub(super) fn show(
        self,
        state: &mut VsrAppState,
        ui: &mut Ui,
        index: usize,
        bar: Rect,
        mut x: f32,
    ) {
        if self.parts.is_empty() {
            return;
        }
        let tab = &state.tabs[index];
        let TabContent::Editor(doc) = &tab.content else { return };
        let p = &state.palette;
        let painter = ui.painter_at(bar);
        let y = bar.center().y;
        let mut chosen = None;
        for (i, (symbol, label)) in self.parts.into_iter().rev().enumerate() {
            if self.with_file || i > 0 {
                icons::codicon(&painter, pos2(x + 8., y), '\u{eab6}', 16., p.breadcrumb_fg);
                x += 16.;
            }
            let pos = symbol.selection_range.start;
            let w = label.size().x.ceil() + if self.icons { 22. } else { 4. };
            let rect =
                Rect::from_min_size(pos2(x, bar.top()), vec2(w, bar.height())).intersect(bar);
            let id = ui.id().with((
                "breadcrumb-symbol",
                tab.id,
                doc.id,
                doc.version,
                doc.language,
                pos,
                &symbol.name,
                i,
            ));
            let response = ui.interact(rect, id, Sense::click());
            let hint = format!("Go to Symbol in Editor — {} (line {})", symbol.name, pos.line + 1);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, hint.as_str())
            });
            let fg = if response.hovered() || response.has_focus() {
                painter.rect_filled(rect, 2., p.list_hover_bg);
                p.foreground
            } else {
                p.breadcrumb_fg
            };
            if self.icons {
                let glyph = match symbol.kind {
                    5 => '\u{eb5b}',
                    6 | 9 | 12 => '\u{ea8c}',
                    10 => '\u{ea95}',
                    23 => '\u{ea91}',
                    _ => '\u{ea8b}',
                };
                icons::codicon(&painter, pos2(x + 9., y), glyph, 16., fg);
            }
            let left = x + if self.icons { 20. } else { 2. };
            painter.galley_with_override_text_color(
                pos2(left, y - label.size().y * 0.5),
                label,
                fg,
            );
            if response.clicked() {
                chosen = Some(symbol);
            }
            super::breadcrumb_hint(response, || hint, None);
            x += w;
        }
        let Some(symbol) = chosen else { return };
        if state.active_tab != Some(tab.id) || crate::app::modal_input_active(state, ui.ctx()) {
            return;
        }
        let Some(path) = doc.path.clone() else { return };
        let mut symbols =
            self.outline.map_or_else(|| syntax(state, doc, None), |list| (*list).clone());
        let selected = symbols.iter().position(|item| item == &symbol).unwrap_or_else(|| {
            // A declaration beyond the bounded file scan is still reachable.
            symbols.truncate(MAX_DECLARATIONS - 1);
            symbols.push(symbol);
            symbols.len() - 1
        });
        for item in &mut symbols {
            item.detail = Some(format!("Line {}", item.selection_range.start.line + 1));
        }
        state.document_symbol_picker = Some(DocumentSymbolPickerState {
            request_id: 0,
            breadcrumb: Some((doc.id, doc.language, selected)),
            path,
            document_version: doc.version,
            loading: false,
            symbols,
            error: None,
        });
        ui.ctx().request_repaint();
    }
}
