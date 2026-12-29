//! Read-only declaration lookups in the highlighter's exact cached tree.

use super::{DocumentId, LanguageId, SyntaxHighlighter};
use std::ops::Range;
use tree_sitter::Node;

/// Maximum number of entries passed to the document symbol picker.
pub const MAX_DECLARATIONS: usize = 256;

/// Byte ranges into the cached document, with a matching LSP SymbolKind.
pub struct Declaration {
    pub extent: Range<usize>,
    pub name: Range<usize>,
    pub kind: u32,
}

fn declaration(node: Node<'_>) -> Option<Declaration> {
    let kind = match node.kind() {
        "mod_item" | "namespace_definition" | "internal_module" => 2,
        "impl_item" | "class_definition" | "class_declaration" | "class_specifier" => 5,
        "method_definition" | "method_declaration" => 6,
        "enum_item" | "enum_declaration" | "enum_specifier" => 10,
        "trait_item" | "interface_declaration" => 11,
        "function_item"
        | "function_definition"
        | "function_declaration"
        | "generator_function_declaration"
        | "function_signature_item" => 12,
        "variable_declarator"
            if matches!(
                node.child_by_field_name("value")?.kind(),
                "arrow_function" | "function_expression"
            ) =>
        {
            12
        }
        "const_item" | "static_item" => 14,
        "struct_item"
        | "struct_specifier"
        | "type_spec"
        | "type_alias_declaration"
        | "type_item" => 23,
        _ => return None,
    };
    let name = match node.kind() {
        "impl_item" => node.child_by_field_name("type")?,
        "function_definition" if node.child_by_field_name("name").is_none() => {
            // C/C++ pointer and function declarators can wrap the name.
            let mut inner = node.child_by_field_name("declarator")?;
            for _ in 0..8 {
                let Some(next) = inner.child_by_field_name("declarator") else { break };
                inner = next;
            }
            if !matches!(inner.kind(), "identifier" | "field_identifier" | "qualified_identifier") {
                return None;
            }
            inner
        }
        _ => node.child_by_field_name("name")?,
    };
    if name.is_missing()
        || name.has_error()
        || name.byte_range().is_empty()
        || name.byte_range().len() > 512
        || name.start_position().row != name.end_position().row
    {
        return None;
    }
    Some(Declaration { extent: node.byte_range(), name: name.byte_range(), kind })
}

impl SyntaxHighlighter {
    /// With a caret, visit only its ancestor chain. Without one, return a
    /// bounded file list for an explicit picker invocation. Never parse here.
    #[must_use]
    pub fn cached_declarations(
        &self,
        id: DocumentId,
        version: u64,
        language: LanguageId,
        caret: Option<usize>,
    ) -> Option<Vec<Declaration>> {
        let cached = self.trees.get(&id)?;
        if (cached.version, cached.language) != (version, language) {
            return None;
        }
        let mut cursor = cached.tree.walk();
        let mut result = Vec::new();
        if let Some(byte) = caret {
            for _ in 0..128 {
                if cursor.goto_first_child_for_byte(byte).is_none()
                    || !cursor.node().byte_range().contains(&byte)
                {
                    break;
                }
                if let Some(item) = declaration(cursor.node()) {
                    result.push(item);
                }
            }
        } else {
            for _ in 0..16_384 {
                if let Some(item) = declaration(cursor.node()) {
                    result.push(item);
                    if result.len() >= MAX_DECLARATIONS {
                        break;
                    }
                }
                if cursor.goto_first_child() {
                    continue;
                }
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        return Some(result);
                    }
                }
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_declarations_follow_only_the_current_caret_path() {
        let id = DocumentId::new(1);
        for (language, text, outer) in [
            (LanguageId::Rust, "impl Спутник {\r\n  fn now() { ping(); }\r\n}", "Спутник"),
            (LanguageId::Python, "class Planet:\n  def now(self):\n    ping()\n", "Planet"),
            (LanguageId::TypeScript, "class Sky { now() { ping(); } }", "Sky"),
        ] {
            let mut syntax = SyntaxHighlighter::new();
            let at = Some(text.find("ping").expect("body"));
            assert!(syntax.cached_declarations(id, 3, language, at).is_none());
            syntax.reparse(id, 3, language, text, None).expect("parse");
            let names = |pos| {
                syntax
                    .cached_declarations(id, 3, language, pos)
                    .expect("cached")
                    .into_iter()
                    .map(|node| &text[node.name])
                    .collect::<Vec<_>>()
            };
            assert_eq!(names(at), [outer, "now"]);
            assert_eq!(names(None), [outer, "now"]);
            assert_eq!(names(Some(0)), [outer]);
            assert!(syntax.cached_declarations(id, 4, language, at).is_none());
            assert!(syntax.cached_declarations(id, 3, LanguageId::Go, at).is_none());
            syntax.remove_document(id);
            assert!(syntax.cached_declarations(id, 3, language, at).is_none());
        }
    }

    #[test]
    fn cached_declarations_cap_the_picker_but_keep_the_active_parent_reachable() {
        let mut syntax = SyntaxHighlighter::new();
        let id = DocumentId::new(2);
        let language = LanguageId::JavaScript;
        let text = format!("{}const launch = () => call();", "function f() {}\n".repeat(300));
        syntax.reparse(id, 1, language, &text, None).expect("parse");
        assert_eq!(syntax.cached_declarations(id, 1, language, None).expect("file").len(), 256);
        let at = text.find("call").expect("body");
        let path = syntax.cached_declarations(id, 1, language, Some(at)).expect("caret");
        assert_eq!(path.len(), 1);
        assert_eq!(&text[path[0].name.clone()], "launch");
    }
}
