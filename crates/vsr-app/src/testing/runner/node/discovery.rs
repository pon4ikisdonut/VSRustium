//! Static discovery never imports project modules. Scan only test-like files
//! with an explicit node:test import and keep the work off the UI thread.
mod cursor;
use super::{Case, Cases, Target, TestId, MAX_CASES, RESULT_BUDGET};
use crate::testing::{Source, Status};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tree_sitter::{Node, ParseOptions, ParseState, Parser};
use vsr_core::LanguageId;

const FILE_LIMIT: usize = 50_000;
const SOURCE_LIMIT: u64 = 1024 * 1024;
const TOTAL_LIMIT: u64 = 16 * SOURCE_LIMIT;

#[derive(Clone, Copy, Debug)]
pub(in crate::testing) struct Call {
    // UTF-8 byte offsets within the original, size-limited source.
    pub start: u32,
    pub end: u32,
    pub line: u32,
    pub count: u32,
}

#[derive(Default)]
pub(in crate::testing) struct Inventory {
    // A file may register only runtime-generated tests, with no static IDs.
    pub files: BTreeMap<Arc<str>, Arc<[u8; 32]>>,
    pub tests: Cases,
    pub duplicates: BTreeSet<TestId>,
    pub skipped: usize,
    remaining: usize,
}

impl Inventory {
    // Retain the last run only for a matching entry file and identical bytes.
    // Static cases take precedence over cached runtime cases within both caps.
    pub(in crate::testing) fn carry_results(&mut self, root: &Path, previous: Cases) -> usize {
        let mut omitted = 0;
        for (id, old) in previous {
            let Target::Node { file, suite } = &id.target else { continue };
            let Some(revision) = &old.node_revision else { continue };
            if self.files.get(file) != Some(revision) {
                continue;
            }
            if let Some(case) = self.tests.get_mut(&id) {
                case.status = old.status;
                case.failure = old.failure;
                case.node_duplicate |= old.node_duplicate;
                continue;
            }
            // A helper imported by the entry file may change independently.
            let Some(source) = &old.source else { continue };
            if !matches!(old.status, Status::Passed | Status::Failed | Status::Skipped)
                || source.path.strip_prefix(root).ok() != Some(Path::new(file.as_ref()))
            {
                continue;
            }
            let size = identity_bytes(file, suite, &id.name);
            if self.tests.len() >= MAX_CASES || size > self.remaining {
                omitted += 1;
                continue;
            }
            self.remaining -= size;
            self.tests.insert(id, old);
        }
        omitted
    }
}

fn identity_bytes(file: &str, suite: &[String], name: &str) -> usize {
    file.len() + name.len() + suite.iter().map(String::len).sum::<usize>()
}

pub(in crate::testing) fn language(path: &Path) -> Option<LanguageId> {
    let kind = match path.extension()?.to_str()? {
        "js" | "mjs" | "cjs" => LanguageId::JavaScript,
        "ts" | "mts" | "cts" => LanguageId::TypeScript,
        _ => return None,
    };
    let stem = path.file_stem()?.to_str()?;
    let test_folder =
        path.iter().any(|part| matches!(part.to_str(), Some("test" | "tests" | "__tests__")));
    (test_folder
        || stem == "test"
        || stem.starts_with("test-")
        || [".test", "-test", "_test", ".spec"].iter().any(|suffix| stem.ends_with(suffix)))
    .then_some(kind)
}

fn literal(node: Node<'_>, bytes: &[u8]) -> Option<String> {
    if !matches!(node.kind(), "string" | "template_string") {
        return None;
    }
    let raw = node.utf8_text(bytes).ok()?;
    if raw.len() < 2 || raw.len() > 4096 {
        return None;
    }
    let body = raw.get(1..raw.len() - 1)?;
    if node.kind() == "template_string" && body.contains("${") {
        return None;
    }
    if !body.contains('\\') {
        return Some(body.into());
    }
    // Only decode escapes we know how to interpret. Run All can still discover
    // the runtime names of computed strings or unsupported escape sequences.
    if raw.starts_with('"') {
        serde_json::from_str(raw).ok()
    } else {
        let mut escaped = String::from("\"");
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => escaped.push_str("\\\""),
                '\\' => match chars.next()? {
                    c @ ('\'' | '\x60') => escaped.push(c),
                    c => {
                        escaped.push('\\');
                        escaped.push(c);
                    }
                },
                _ => escaped.push(c),
            }
        }
        escaped.push('"');
        serde_json::from_str(&escaped).ok()
    }
}

fn first_argument(call: Node<'_>) -> Option<Node<'_>> {
    let args = call.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    let first = args.named_children(&mut cursor).find(|n| !n.is_extra());
    first
}

fn imported(node: Node<'_>, bytes: &[u8]) -> bool {
    let source = match node.kind() {
        "import_statement" => node.child_by_field_name("source"),
        "call_expression"
            if node
                .child_by_field_name("function")
                .and_then(|f| f.utf8_text(bytes).ok())
                .is_some_and(|s| matches!(s, "require" | "import")) =>
        {
            first_argument(node)
        }
        _ => None,
    };
    source.and_then(|s| literal(s, bytes)).as_deref() == Some("node:test")
}

fn declaration(node: Node<'_>, bytes: &[u8]) -> Option<bool> {
    if node.kind() != "call_expression" {
        return None;
    }
    let callee = node.child_by_field_name("function")?.utf8_text(bytes).ok()?;
    let base = [".todo", ".only", ".skip"]
        .iter()
        .find_map(|suffix| callee.strip_suffix(suffix))
        .unwrap_or(callee);
    match base {
        "test" | "it" | "test.it" | "test.test" => Some(false),
        "describe" | "suite" | "test.describe" | "test.suite" => Some(true),
        _ => None,
    }
}

fn identity(file: &Arc<str>, node: Node<'_>, bytes: &[u8]) -> Option<TestId> {
    let name = literal(first_argument(node)?, bytes)?;
    if name.is_empty() {
        return None;
    }
    let mut suite = Vec::new();
    let mut ancestor = node.parent();
    for _ in 0..128 {
        let Some(parent) = ancestor else {
            suite.reverse();
            return Some(TestId {
                target: Target::Node { file: file.clone(), suite: suite.into() },
                name: name.into(),
            });
        };
        match declaration(parent, bytes) {
            Some(true) => suite.push(literal(first_argument(parent)?, bytes)?),
            Some(false) => return None,
            None => {}
        }
        ancestor = parent.parent();
    }
    None
}

fn scan_file(
    index: &mut Inventory,
    parser: &mut Parser,
    file: Arc<str>,
    bytes: &[u8],
    cancel: &AtomicBool,
) -> io::Result<()> {
    if !bytes.windows(9).any(|w| w == b"node:test") {
        return Ok(());
    }
    let mut cancelled = |_: &ParseState| cancel.load(Ordering::Relaxed);
    let options = ParseOptions::new().progress_callback(&mut cancelled);
    let mut read = |offset, _| bytes.get(offset..).unwrap_or_default();
    let Some(tree) = parser.parse_with_options(&mut read, None, Some(options)) else {
        if cancel.load(Ordering::Relaxed) {
            return Err(super::cancelled());
        }
        index.skipped += 1;
        return Ok(());
    };
    let mut found = false;
    let mut static_file = cursor::Check::new(tree.root_node(), bytes);
    let mut cases = Vec::new();
    let mut cursor = tree.walk();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(super::cancelled());
        }
        let node = cursor.node();
        let import = imported(node, bytes);
        found |= import;
        let kind = declaration(node, bytes);
        if let Some(check) = &mut static_file {
            if !check.accept(node, bytes, import, kind) {
                static_file = None;
            }
        }
        if kind == Some(false) {
            if let Some(id) = identity(&file, node, bytes) {
                let Target::Node { suite, .. } = &id.target else { unreachable!() };
                let size = identity_bytes(&file, suite, &id.name);
                index.remaining = index.remaining.checked_sub(size).ok_or_else(|| {
                    io::Error::other("Node test index exceeds its memory budget.")
                })?;
                if cases.len() + index.tests.len() >= MAX_CASES {
                    return Err(io::Error::other("Too many Node tests. Open a smaller folder."));
                }
                let source =
                    Source { path: file.as_ref().into(), line: node.start_position().row + 1 };
                let call = Call {
                    start: node.start_byte() as u32,
                    end: node.end_byte() as u32,
                    line: source.line as u32,
                    count: 0,
                };
                cases.push((
                    id,
                    Case { source: Some(source), node_call: Some(call), ..Case::default() },
                ));
            } else {
                static_file = None;
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                if found {
                    let revision = Arc::new(Sha256::digest(bytes).into());
                    let count = cases.len() as u32;
                    let complete = static_file.is_some_and(|check| check.complete());
                    for (_, case) in &mut cases {
                        case.node_revision = Some(Arc::clone(&revision));
                        if let Some(call) = &mut case.node_call {
                            call.count = count;
                        }
                        if !complete {
                            case.node_call = None;
                        }
                    }
                    index.files.insert(file, revision);
                    for (id, case) in cases {
                        if index.tests.insert(id.clone(), case).is_some() {
                            index.duplicates.insert(id);
                        }
                    }
                }
                return Ok(());
            }
        }
    }
}

pub(in crate::testing) fn scan(
    root: &Path,
    cancel: &Arc<AtomicBool>,
    selected: &BTreeSet<Arc<str>>,
) -> io::Result<Inventory> {
    let mut index = Inventory { remaining: RESULT_BUDGET, ..Inventory::default() };
    let paths = vsr_workspace::index_workspace_files(root, &[], FILE_LIMIT + 1, Some(cancel))
        .map_err(io::Error::other)?;
    if paths.len() > FILE_LIMIT {
        return Err(io::Error::other(
            "More than 50,000 files. Open a smaller folder for Node tests.",
        ));
    }
    let mut parser = Parser::new();
    let mut budget = TOTAL_LIMIT;
    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            return Err(super::cancelled());
        }
        let Ok(relative) = path.strip_prefix(root) else { continue };
        let Some(lang) = language(relative) else { continue };
        let Some(file) = relative.to_str() else {
            index.skipped += 1;
            continue;
        };
        #[cfg(windows)]
        let file = file.replace('\\', "/");
        let file: Arc<str> = file.into();
        if !selected.is_empty() && !selected.contains(&file) {
            continue;
        }
        if !path.canonicalize().is_ok_and(|p| p == path)
            || !path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= SOURCE_LIMIT)
        {
            index.skipped += 1;
            continue;
        }
        let mut bytes = Vec::new();
        let n = std::fs::File::open(&path)?.take(SOURCE_LIMIT + 1).read_to_end(&mut bytes)? as u64;
        if n > SOURCE_LIMIT {
            index.skipped += 1;
            continue;
        }
        budget = budget.checked_sub(n).ok_or_else(|| {
            io::Error::other("Node test sources exceed 16 MiB. Open a smaller folder.")
        })?;
        let (grammar, _) = vsr_syntax::grammar_spec(lang)
            .ok_or_else(|| io::Error::other("Missing Node source grammar."))?;
        parser.set_language(&grammar).map_err(io::Error::other)?;
        scan_file(&mut index, &mut parser, file, &bytes, cancel)?;
    }
    Ok(index)
}
