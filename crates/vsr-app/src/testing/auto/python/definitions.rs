//! Read declarations, never Python objects. Restrict traversal to the module
//! and direct class bodies so nested helpers do not appear as tests.
use super::Provider;
use std::collections::BTreeSet;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use tree_sitter::{Node, ParseOptions, ParseState, Parser};

fn definition(node: Node<'_>) -> Node<'_> {
    if node.kind() == "decorated_definition" {
        node.child_by_field_name("definition").unwrap_or(node)
    } else {
        node
    }
}

fn name<'a>(node: Node<'_>, bytes: &'a [u8]) -> Option<&'a str> {
    node.child_by_field_name("name")?.utf8_text(bytes).ok()
}

// Support direct imports, including "import unittest as ut" and
// "from unittest import TestCase as Base", without following re-exports.
fn bases(module: Node<'_>, bytes: &[u8]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut cursor = module.walk();
    for node in module.named_children(&mut cursor) {
        let from = match node.kind() {
            "import_statement" => false,
            "import_from_statement"
                if node
                    .child_by_field_name("module_name")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    == Some("unittest") =>
            {
                true
            }
            _ => continue,
        };
        let mut imports = node.walk();
        for item in node.children_by_field_name("name", &mut imports) {
            let Ok(source) = item.child_by_field_name("name").unwrap_or(item).utf8_text(bytes)
            else {
                continue;
            };
            let local = item
                .child_by_field_name("alias")
                .and_then(|n| n.utf8_text(bytes).ok())
                .unwrap_or(source);
            if from && matches!(source, "TestCase" | "IsolatedAsyncioTestCase") {
                names.insert(local.to_owned());
            } else if !from && source == "unittest" {
                names.insert(format!("{local}.TestCase"));
                names.insert(format!("{local}.IsolatedAsyncioTestCase"));
            }
        }
    }
    names
}

fn fixture(node: Node<'_>, bytes: &[u8]) -> bool {
    if node.kind() != "decorated_definition" {
        return false;
    }
    let mut cursor = node.walk();
    let found = node.named_children(&mut cursor).any(|n| {
        n.kind() == "decorator"
            && n.utf8_text(bytes).is_ok_and(|text| {
                matches!(
                    text.split('(').next().unwrap_or_default().trim(),
                    "@pytest.fixture" | "@fixture" | "@pytest.yield_fixture"
                )
            })
    });
    found
}

pub(super) fn collect(
    parser: &mut Parser,
    provider: Provider,
    bytes: &[u8],
    cancel: &AtomicBool,
    mut add: impl FnMut(&str, &str, usize) -> io::Result<()>,
) -> io::Result<bool> {
    let mut cancelled = |_: &ParseState| cancel.load(Ordering::Relaxed);
    let options = ParseOptions::new().progress_callback(&mut cancelled);
    let mut read = |offset, _| bytes.get(offset..).unwrap_or_default();
    let Some(tree) = parser.parse_with_options(&mut read, None, Some(options)) else {
        return Err(io::ErrorKind::Interrupted.into());
    };
    let module = tree.root_node();
    if module.has_error() {
        return Ok(false);
    }
    let unittest = bases(module, bytes);
    let pytest = provider == Provider::Pytest;
    let mut cursor = module.walk();
    for child in module.named_children(&mut cursor) {
        super::check_cancel(cancel)?;
        let node = definition(child);
        let Some(label) = name(node, bytes) else { continue };
        if node.kind() == "function_definition" {
            if pytest && label.starts_with("test") && !fixture(child, bytes) {
                add("", label, node.start_position().row + 1)?;
            }
            continue;
        }
        if node.kind() != "class_definition" {
            continue;
        }
        let case = node.child_by_field_name("superclasses").is_some_and(|parents| {
            let mut cursor = parents.walk();
            let found = parents
                .named_children(&mut cursor)
                .any(|base| base.utf8_text(bytes).is_ok_and(|base| unittest.contains(base)));
            found
        });
        if !(case || pytest && label.starts_with("Test")) {
            continue;
        }
        let Some(body) = node.child_by_field_name("body") else { continue };
        let mut methods = body.walk();
        if !case
            && body.named_children(&mut methods).any(|n| {
                let method = definition(n);
                method.kind() == "function_definition"
                    && matches!(name(method, bytes), Some("__init__" | "__new__"))
            })
        {
            continue;
        }
        for item in body.named_children(&mut methods) {
            super::check_cancel(cancel)?;
            let method = definition(item);
            if method.kind() == "function_definition" && !fixture(item, bytes) {
                if let Some(test) = name(method, bytes).filter(|s| s.starts_with("test")) {
                    add(label, test, method.start_position().row + 1)?;
                }
            }
        }
    }
    Ok(true)
}
