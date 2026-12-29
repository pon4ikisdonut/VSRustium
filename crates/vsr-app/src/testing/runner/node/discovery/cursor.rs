//! A stricter subset for cursor runs. An unrecognized registration can
//! produce a second runtime match, even if its own row is hidden in the tree.
use super::{declaration, first_argument, literal, Node};

#[derive(Default)]
pub(super) struct Check {
    imported: u8,
    used: u8,
}

fn binding(name: &str) -> u8 {
    match name {
        "test" => 1,
        "it" => 2,
        "describe" => 4,
        "suite" => 8,
        _ => 0,
    }
}

impl Check {
    pub(super) fn new(root: Node<'_>, bytes: &[u8]) -> Option<Self> {
        // Node counts these as physical newlines; the JS grammar's rows
        // count LF. Do not mix the two coordinate systems.
        let text = std::str::from_utf8(bytes).ok()?;
        (!root.has_error()
            && !text.contains(['\u{2028}', '\u{2029}'])
            && !bytes.windows(2).any(|s| s[0] == b'\r' && s[1] != b'\n'))
        .then(Self::default)
    }

    pub(super) fn complete(self) -> bool {
        self.used != 0 && self.used & !self.imported == 0
    }

    pub(super) fn accept(
        &mut self,
        node: Node<'_>,
        bytes: &[u8],
        import: bool,
        kind: Option<bool>,
    ) -> bool {
        if import {
            return self.import(node, bytes).is_some();
        }
        if kind.is_some() {
            let Some(name) = first_argument(node).and_then(|n| literal(n, bytes)) else {
                return false;
            };
            if name.trim().is_empty() || !direct(node, bytes) {
                return false;
            }
            let Some(function) = node.child_by_field_name("function") else { return false };
            let callee = function.utf8_text(bytes).unwrap_or_default();
            self.used |= binding(callee.split('.').next().unwrap_or_default());
        }
        match node.kind() {
            // A nested t.test(), a renamed registrar or a computed call
            // cannot be isolated with Node's name patterns.
            "member_expression" => {
                let Some(property) = node.child_by_field_name("property") else { return false };
                binding(property.utf8_text(bytes).unwrap_or_default()) == 0
                    || node.child_by_field_name("object").is_some_and(|object| {
                        object.kind() == "identifier" && object.utf8_text(bytes) == Ok("test")
                    })
            }
            "subscript_expression" => {
                let index = node.child_by_field_name("index").and_then(|n| literal(n, bytes));
                match index {
                    Some(key) => binding(&key) == 0,
                    None => !node.parent().is_some_and(|parent| {
                        parent.kind() == "call_expression"
                            && parent.child_by_field_name("function") == Some(node)
                    }),
                }
            }
            "pair_pattern" => node.child_by_field_name("key").is_some_and(|key| {
                binding(key.utf8_text(bytes).unwrap_or_default()) == 0
                    && literal(key, bytes).is_none_or(|key| binding(&key) == 0)
            }),
            "shorthand_property_identifier_pattern"
                if binding(node.utf8_text(bytes).unwrap_or_default()) != 0 =>
            {
                node.parent()
                    .and_then(|pattern| pattern.parent())
                    .and_then(|parent| parent.child_by_field_name("value"))
                    .is_some_and(|value| super::imported(value, bytes))
            }
            "identifier" if binding(node.utf8_text(bytes).unwrap_or_default()) != 0 => {
                registration_reference(node, bytes)
            }
            _ => true,
        }
    }

    fn import(&mut self, node: Node<'_>, bytes: &[u8]) -> Option<()> {
        let mut group = if node.kind() == "import_statement" {
            let mut cursor = node.walk();
            let mut children = node.named_children(&mut cursor);
            children.find(|n| n.kind() == "import_clause")?
        } else {
            let parent = node.parent()?;
            if parent.kind() != "variable_declarator" {
                return None;
            }
            parent.child_by_field_name("name")?
        };
        if group.kind() == "identifier" {
            self.imported |= binding("test");
            return (group.utf8_text(bytes).ok()? == "test").then_some(());
        }
        if group.kind() == "import_clause" {
            let mut cursor = group.walk();
            let mut names = None;
            for item in group.named_children(&mut cursor).filter(|n| !n.is_extra()) {
                match item.kind() {
                    "named_imports" => names = Some(item),
                    "identifier" if item.utf8_text(bytes).ok()? == "test" => {
                        self.imported |= binding("test")
                    }
                    "namespace_import" if item.named_child(0)?.utf8_text(bytes).ok()? == "test" => {
                        self.imported |= binding("test");
                    }
                    _ => return None,
                }
            }
            let Some(named) = names else { return Some(()) };
            group = named;
        }
        let mut cursor = group.walk();
        for item in group.named_children(&mut cursor).filter(|n| !n.is_extra()) {
            let name = match item.kind() {
                "shorthand_property_identifier_pattern" => item,
                "import_specifier" if item.child_by_field_name("alias").is_none() => {
                    item.child_by_field_name("name")?
                }
                _ => return None,
            };
            self.imported |= binding(name.utf8_text(bytes).ok()?);
        }
        Some(())
    }
}

fn registration_reference(mut node: Node<'_>, bytes: &[u8]) -> bool {
    for _ in 0..3 {
        let Some(parent) = node.parent() else { break };
        match parent.kind() {
            "import_specifier" | "namespace_import" | "import_clause" => return true,
            "variable_declarator" => {
                return parent.child_by_field_name("name") == Some(node)
                    && parent
                        .child_by_field_name("value")
                        .is_some_and(|n| super::imported(n, bytes));
            }
            "call_expression" => {
                return parent.child_by_field_name("function") == Some(node)
                    && declaration(parent, bytes).is_some();
            }
            "member_expression" => node = parent,
            _ => break,
        }
    }
    false
}

// Each suite is checked separately. Require a direct statement at module
// level or in a suite callback, never a loop, conditional or another test.
fn direct(mut node: Node<'_>, bytes: &[u8]) -> bool {
    for _ in 0..12 {
        let Some(parent) = node.parent() else { break };
        match parent.kind() {
            "program" => return true,
            "await_expression"
            | "expression_statement"
            | "parenthesized_expression"
            | "statement_block" => {
                node = parent;
            }
            "arrow_function" | "function_expression" => {
                return parent.child_by_field_name("body") == Some(node)
                    && parent
                        .parent()
                        .filter(|n| n.kind() == "arguments")
                        .and_then(|n| n.parent())
                        .is_some_and(|n| declaration(n, bytes) == Some(true));
            }
            _ => break,
        }
    }
    false
}
