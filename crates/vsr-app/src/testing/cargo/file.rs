//! Stronger evidence than the optional source link used for navigation.
//! Only a complete local libtest listing can authorize a file run.
use super::{Arc, BTreeMap, CargoTarget, Path, PathBuf, Source, TestId};
use crate::testing::{coverage, Target, VsrAppState};
use sha2::{Digest, Sha256};
use std::ops::Range;
use toml_edit::{DocumentMut, TableLike};
use tree_sitter::Node;

pub(super) fn read(root: &Path, file: &Path, budget: &mut u64) -> Option<(PathBuf, Vec<u8>)> {
    let (path, meta) = coverage::inspect_local(root, file).ok()?;
    let bytes = coverage::read_checked(
        &path,
        &meta,
        (*budget).min(2 * 1024 * 1024),
        "Cargo source too large",
    )
    .ok()?;
    *budget -= bytes.len() as u64;
    Some((path, bytes))
}

// Match the entire value against one Rust string token. Quoted fragments,
// byte strings and macro calls are not equivalent to a literal argument.
fn string_value(attr: Node<'_>, bytes: &[u8], value: &str) -> bool {
    let value = value.trim();
    if !value.starts_with(['"', 'r']) {
        return false;
    }
    let Some(offset) = attr.utf8_text(bytes).ok().and_then(|text| text.find(value)) else {
        return false;
    };
    let start = attr.start_byte() + offset;
    let end = start + value.len();
    attr.descendant_for_byte_range(start, end).is_some_and(|token| {
        matches!(token.kind(), "string_literal" | "raw_string_literal")
            && token.byte_range() == (start..end)
    })
}

fn test_option(attr: Node<'_>, bytes: &[u8], text: &str) -> bool {
    if let Some((name, value)) = text.split_once('=') {
        if name.trim_end() == "ignore" {
            return string_value(attr, bytes, value);
        }
    }
    let Some((name, args)) = text.strip_suffix(')').and_then(|s| s.split_once('(')) else {
        return false;
    };
    let args = args.trim_end();
    let args = args.strip_suffix(',').unwrap_or(args);
    name.trim_end() == "should_panic"
        && args.split_once('=').is_some_and(|(key, value)| {
            key.trim() == "expected" && string_value(attr, bytes, value)
        })
}

// Lint names and tool paths such as clippy::all never redirect a module.
fn lint(attr: Node<'_>, bytes: &[u8], text: &str) -> bool {
    let Some((name, args)) = text.strip_suffix(')').and_then(|s| s.split_once('(')) else {
        return false;
    };
    if !matches!(name.trim_end(), "allow" | "warn" | "deny" | "forbid" | "expect") {
        return false;
    }
    let args = args.trim_end();
    let args = args.strip_suffix(',').unwrap_or(args);
    let paths = if let Some((head, value)) = args.split_once('=') {
        let Some((paths, key)) = head.rsplit_once(',') else { return false };
        if key.trim() != "reason" || !string_value(attr, bytes, value) {
            return false;
        }
        paths
    } else {
        args
    };
    paths.split(',').all(|path| {
        path.split("::").all(|part| {
            let part = part.trim();
            part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    })
}

// Inner attributes can override module paths or install a custom test runner.
pub(super) fn standard_inner(attr: Node<'_>, bytes: &[u8]) -> bool {
    let Ok(text) = attr.utf8_text(bytes) else { return false };
    // Keep previously supported crate lint lists, including inline comments.
    if ["#![allow(", "#![warn(", "#![deny(", "#![forbid("]
        .into_iter()
        .any(|prefix| text.starts_with(prefix))
    {
        return true;
    }
    let Some(text) = text.strip_prefix("#![").and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    text.trim() == "cfg(test)" || lint(attr, bytes, text.trim())
}

// Follow only conventional module paths. In particular a #[path] or
// #[cfg_attr] may point at a different file containing the same function.
pub(super) fn start(node: Node<'_>, bytes: &[u8], function: bool) -> Option<usize> {
    let mut previous = node.prev_named_sibling();
    let mut start = node.start_byte();
    let mut test = false;
    while let Some(attr) = previous {
        previous = attr.prev_named_sibling();
        match attr.kind() {
            "line_comment" | "block_comment" => continue,
            "attribute_item" => {
                let text =
                    attr.utf8_text(bytes).ok()?.strip_prefix("#[")?.strip_suffix(']')?.trim();
                match text {
                    "test" if function && !test => test = true,
                    "cfg(test)" => {}
                    "ignore" | "should_panic" if function => {}
                    _ if lint(attr, bytes, text)
                        || (function && test_option(attr, bytes, text)) => {}
                    _ => return None,
                }
                start = attr.start_byte();
            }
            _ => break,
        }
    }
    (test == function).then_some(start)
}

#[derive(Debug)]
struct Site {
    source: Source,
    span: Range<usize>,
}

// Cargo metadata omits the harness flag. Read the selected package's own
// target declaration, including decoded TOML keys and inline tables.
fn standard_harness(target: &CargoTarget, bytes: &[u8]) -> Option<()> {
    let doc = std::str::from_utf8(bytes).ok()?.parse::<DocumentMut>().ok()?;
    let package = doc.get("package")?.as_table_like()?;
    if package.get("name")?.as_str()? != target.package {
        return None;
    }
    let dir = target.manifest.parent()?;
    let kind = target.flag.strip_prefix("--")?;
    let mut found = false;
    let mut check = |entry: &dyn TableLike| -> Option<()> {
        let matches = match entry.get("name") {
            Some(name) => name.as_str()? == target.name,
            None if kind == "lib" => target.package.replace('-', "_") == target.name,
            None => return None,
        };
        let path = match entry.get("path") {
            Some(path) => Some(dir.join(path.as_str()?)),
            None => None,
        };
        if !matches {
            return (kind != "lib" && path.as_ref() != Some(&target.source)).then_some(());
        }
        if found
            || path.is_some_and(|p| p != target.source)
            || entry.get("harness").is_some_and(|value| value.as_bool() != Some(true))
        {
            return None;
        }
        found = true;
        Some(())
    };
    if let Some(section) = doc.get(kind) {
        if kind == "lib" {
            check(section.as_table_like()?)?;
        } else if let Some(entries) = section.as_array_of_tables() {
            for entry in entries.iter() {
                check(entry)?;
            }
        } else {
            for entry in section.as_array()?.iter() {
                check(entry.as_inline_table()?)?;
            }
        }
    }
    // Implicit targets have Cargo's default harness. Require the standard
    // source layout when no declaration identifies this target.
    let source = target.source.strip_prefix(dir).ok()?;
    let implicit = match kind {
        "lib" => {
            source == Path::new("src/lib.rs") && target.name == target.package.replace('-', "_")
        }
        "bin" if source == Path::new("src/main.rs") => target.name == target.package,
        "bin" | "test" => {
            let base =
                Path::new(if kind == "bin" { "src/bin" } else { "tests" }).join(&target.name);
            source == base.with_extension("rs") || source == base.join("main.rs")
        }
        _ => false,
    };
    (found || implicit).then_some(())
}

#[derive(Debug)]
pub(in crate::testing) struct Catalog {
    pub target: Arc<CargoTarget>,
    inputs: BTreeMap<PathBuf, [u8; 32]>,
    sites: BTreeMap<String, Site>,
}

impl Catalog {
    pub(super) fn new(target: Arc<CargoTarget>) -> Self {
        Self { target, inputs: BTreeMap::new(), sites: BTreeMap::new() }
    }

    pub(super) fn record(&mut self, path: &Path, bytes: &[u8]) -> bool {
        self.inputs.len() < 512
            && std::str::from_utf8(bytes).is_ok()
            && self.inputs.insert(path.to_owned(), Sha256::digest(bytes).into()).is_none()
    }

    pub(super) fn insert(
        &mut self,
        name: String,
        node: Node<'_>,
        bytes: &[u8],
        source: &Source,
    ) -> bool {
        let Some(first) = start(node, bytes, true) else { return false };
        let site = Site { source: source.clone(), span: first..node.end_byte() };
        self.sites.insert(name, site).is_none()
    }

    pub(super) fn finish(mut self, root: &Path, count: usize, budget: &mut u64) -> Option<Self> {
        if self.sites.len() != count
            || self.target.workspace != root
            || !matches!(self.target.flag, "--lib" | "--bin" | "--test")
            || self.target.name.is_empty()
            || self.target.name.starts_with('-')
            || !self.target.name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
            || self.target.id.is_empty()
            || !self.target.manifest.is_absolute()
        {
            return None;
        }
        let (path, bytes) = read(root, &self.target.manifest, budget)?;
        standard_harness(&self.target, &bytes)?;
        if !self.record(&path, &bytes) {
            return None;
        }
        let workspace = root.join("Cargo.toml");
        if path != workspace {
            let (path, bytes) = read(root, &workspace, budget)?;
            if !self.record(&path, &bytes) {
                return None;
            }
        }
        Some(self)
    }

    pub fn clean(&self, state: &VsrAppState) -> bool {
        !state.tabs.iter().any(|tab| {
            tab.is_dirty() && tab.file_path().is_some_and(|p| self.inputs.contains_key(p))
        })
    }

    pub fn revision(&self, id: &TestId, source: &Source) -> Option<&[u8; 32]> {
        let site = self.sites.get(id.name.as_ref())?;
        if !matches!(&id.target, Target::Cargo(t) if t == &self.target) || &site.source != source {
            return None;
        }
        self.inputs.get(&source.path)
    }

    pub fn matches(&self, path: &Path, ids: &[TestId]) -> bool {
        !ids.is_empty()
            && self
                .sites
                .iter()
                .filter(|(_, s)| s.source.path == path)
                .map(|(name, _)| name.as_str())
                .eq(ids.iter().map(|id| id.name.as_ref()))
            && ids.iter().all(|id| matches!(&id.target, Target::Cargo(t) if t == &self.target))
    }

    pub fn start(&self, id: &TestId) -> Option<usize> {
        Some(self.sites.get(id.name.as_ref())?.span.start)
    }

    pub fn at(&self, id: &TestId, byte: usize) -> Option<usize> {
        let site = self.sites.get(id.name.as_ref())?;
        site.span.contains(&byte).then_some(site.source.line)
    }

    pub fn unchanged(&self, root: &Path) -> bool {
        let mut budget = 16 * 1024 * 1024;
        root == self.target.workspace
            && self.inputs.iter().all(|(path, hash)| {
                read(root, path, &mut budget).is_some_and(|(resolved, bytes)| {
                    resolved == *path && <[u8; 32]>::from(Sha256::digest(&bytes)) == *hash
                })
            })
    }
}
