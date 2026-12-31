//! Match a saved definition to the local collector's exact IDs. A
//! source preview, indentation or the nearest preceding test is not evidence.
use super::{coverage, Arc, CursorRun, Explorer, Plan, Provider, VsrAppState, CHANGED};
use std::path::Path;
use std::time::{Duration, Instant};
use tree_sitter::{Node, ParseOptions, ParseState, Parser};
use vsr_core::LanguageId;

const PLACE: &str = "Place one caret inside a discovered Python test definition.";
const AMBIGUOUS: &str = "Cannot isolate this Python test. Select it in Test Explorer.";

struct Definition<'a> {
    class: Option<&'a str>,
    name: &'a str,
    first: usize,
    declaration: usize,
    last: usize,
}

fn definition(text: &str, row: usize) -> Option<Definition<'_>> {
    let bytes = text.as_bytes();
    let (grammar, _) = vsr_syntax::grammar_spec(LanguageId::Python)?;
    let mut parser = Parser::new();
    parser.set_language(&grammar).ok()?;
    let deadline = Instant::now() + Duration::from_millis(200);
    let mut expired = |_: &ParseState| Instant::now() >= deadline;
    let options = ParseOptions::new().progress_callback(&mut expired);
    let mut read = |offset, _| bytes.get(offset..).unwrap_or_default();
    let tree = parser.parse_with_options(&mut read, None, Some(options))?;
    let module = tree.root_node();
    if module.has_error() {
        return None;
    }

    fn enclosing(body: Node<'_>, row: usize) -> Option<Node<'_>> {
        let mut walk = body.walk();
        let child = body
            .named_children(&mut walk)
            .find(|n| n.start_position().row <= row && row <= n.end_position().row);
        child
    }
    fn unwrap(node: Node<'_>) -> Node<'_> {
        node.child_by_field_name("definition").unwrap_or(node)
    }
    let name = |node: Node<'_>| node.child_by_field_name("name")?.utf8_text(bytes).ok();
    let mut outer = enclosing(module, row)?;
    let mut function = unwrap(outer);
    let mut class = None;
    if function.kind() == "class_definition" {
        class = Some(name(function)?);
        outer = enclosing(function.child_by_field_name("body")?, row)?;
        function = unwrap(outer);
    }
    if function.kind() != "function_definition" {
        return None;
    }
    Some(Definition {
        class,
        name: name(function)?,
        first: outer.start_position().row + 1,
        declaration: function.start_position().row + 1,
        last: outer.end_position().row + 1,
    })
}

impl Definition<'_> {
    fn id(&self, provider: Provider, relative: &Path) -> Option<String> {
        let (file, sep) = if provider == Provider::Pytest {
            let path = relative.iter().map(|part| part.to_str()).collect::<Option<Vec<_>>>()?;
            (path.join("/"), "::")
        } else {
            self.class?;
            let module = relative.with_extension("");
            let parts = module.iter().map(|part| part.to_str()).collect::<Option<Vec<_>>>()?;
            (parts.join("."), ".")
        };
        let class = self.class.map_or_else(String::new, |name| format!("{name}{sep}"));
        Some(format!("{file}{sep}{class}{}", self.name))
    }
}

impl Plan {
    pub(in crate::testing) fn at_cursor(
        model: &Explorer,
        state: &VsrAppState,
    ) -> Result<Self, &'static str> {
        if matches!(model.provider, Provider::Node | Provider::Rust) {
            return Self::indexed_at_cursor(model, state);
        }
        let plan = Self::capture(model, state)?;
        let doc = state.active_doc().ok_or(CHANGED)?;
        let cursor = doc.primary_cursor();
        if doc.cursors.len() != 1 || !cursor.is_collapsed() || cursor.head > doc.buffer.len_chars()
        {
            return Err(PLACE);
        }
        let text = doc.buffer.text();
        // Tree-sitter and the collector count physical lines. Rope positions
        // may also include Unicode line separators inside string literals.
        let byte = doc.buffer.char_to_byte(cursor.head);
        let row = text[..byte].bytes().filter(|b| *b == b'\n').count();
        plan.python_at(model, &text, row)
    }

    pub(super) fn python_at(
        mut self,
        model: &Explorer,
        text: &str,
        row: usize,
    ) -> Result<Self, &'static str> {
        if text.as_bytes().windows(2).any(|s| s[0] == b'\r' && s[1] != b'\n') {
            return Err(AMBIGUOUS);
        }
        let function = definition(text, row).ok_or(PLACE)?;
        let relative = self.path.strip_prefix(&model.root).map_err(|_| CHANGED)?;
        let base = function.id(model.provider, relative).ok_or(AMBIGUOUS)?;
        let mut ids = Vec::new();
        let mut matched = None;
        for id in &self.selection.ids {
            let (_, line) = self.selection.locations.get(id.name.as_ref()).ok_or(CHANGED)?;
            if !(function.first..=function.last).contains(line) {
                continue;
            }
            // co_firstlineno and pytest location can point at the first decorator.
            // Keep parameter suffixes opaque, including embedded '::' and brackets.
            let suffix = id.name.strip_prefix(&base).ok_or(AMBIGUOUS)?;
            let parameter = model.provider == Provider::Pytest
                && suffix.starts_with('[')
                && suffix.ends_with(']');
            if (*line != function.first && *line != function.declaration)
                || (!suffix.is_empty() && !parameter)
                || matched
                    .replace((*line, parameter))
                    .is_some_and(|prev| prev != (*line, parameter))
            {
                return Err(AMBIGUOUS);
            }
            ids.push(id.clone());
        }
        let (line, _) = matched.ok_or(PLACE)?;
        let selected = Arc::new(coverage::Selection::from_ids(model, ids)?);
        let catalog = std::mem::replace(&mut self.selection, selected);
        self.cursor = Some(CursorRun { catalog, line, byte: None, from_gutter: false });
        Ok(self)
    }

    fn indexed_at_cursor(model: &Explorer, state: &VsrAppState) -> Result<Self, &'static str> {
        let caret = if model.provider == Provider::Rust {
            "Place one caret inside a discovered Rust #[test] function."
        } else {
            "Place one caret inside a discovered node:test or it call."
        };
        let plan = Self::capture(model, state)?;
        let doc = state.active_doc().ok_or(CHANGED)?;
        let [cursor] = doc.cursors.as_slice() else { return Err(caret) };
        if !cursor.is_collapsed() {
            return Err(caret);
        }
        // Discovery indexes the bytes on disk. Save can normalize CRLF
        // without changing the rope; count physical newlines, not Ropey rows.
        let line = doc.buffer.char_to_lsp(cursor.head).ok_or(caret)?.line;
        let prefix = doc.buffer.rope().slice(..cursor.head);
        let breaks =
            prefix.chunks().flat_map(str::bytes).filter(|&b| matches!(b, b'\r' | b'\n')).count();
        let bom = if doc.encoding == vsr_editor::EncodingInfo::Utf8Bom { 3 } else { 0 };
        let byte = bom + prefix.len_bytes() - breaks + line * doc.line_ending().as_str().len();
        plan.indexed_at(model, byte, caret)
    }

    pub(super) fn indexed_at(
        mut self,
        model: &Explorer,
        byte: usize,
        caret: &'static str,
    ) -> Result<Self, &'static str> {
        const STATIC: &str = "Cannot isolate this Node test. Discover direct, uniquely named tests with literal names.";
        let mut matched = None;
        for id in &self.selection.ids {
            if let Some(catalog) = &self.cargo {
                if let Some(line) = catalog.at(id, byte) {
                    if matched.replace((id.clone(), line)).is_some() {
                        return Err(CHANGED);
                    }
                }
                continue;
            }
            let node = self.selection.node.as_ref().ok_or(CHANGED)?;
            let call = model.tests.get(id).and_then(|case| case.node_call).ok_or(STATIC)?;
            let line = call.line as usize;
            if call.count as usize != self.selection.ids.len() || node.lines.get(id) != Some(&line)
            {
                return Err(CHANGED);
            }
            if (call.start as usize..=call.end as usize).contains(&byte)
                && matched.replace((id.clone(), line)).is_some()
            {
                return Err(STATIC);
            }
        }
        let (id, line) = matched.ok_or(caret)?;
        let selected = Arc::new(coverage::Selection::from_ids(model, vec![id])?);
        let catalog = std::mem::replace(&mut self.selection, selected);
        self.cursor = Some(CursorRun { catalog, line, byte: Some(byte), from_gutter: false });
        Ok(self)
    }
}
