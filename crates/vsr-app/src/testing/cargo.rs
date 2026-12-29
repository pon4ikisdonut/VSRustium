//! Cargo package/target identity, standard libtest output and source locations.
mod file;
pub(super) use file::Catalog;

use super::{Case, Cases, Failure, Source, Status, TestId};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::process::Command;

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct CargoTarget {
    package: String,
    flag: &'static str,
    name: String,
    id: String,
    workspace: PathBuf,
    source: PathBuf,
    manifest: PathBuf,
    pub optional: bool,
}

impl CargoTarget {
    // Keep distinct packages, build targets and manifests separate even if
    // the abbreviated label and test name are identical.
    pub(super) fn history_parts(&self) -> [&[u8]; 8] {
        [
            self.package.as_bytes(),
            self.flag.as_bytes(),
            self.name.as_bytes(),
            self.id.as_bytes(),
            self.workspace.as_os_str().as_encoded_bytes(),
            self.source.as_os_str().as_encoded_bytes(),
            self.manifest.as_os_str().as_encoded_bytes(),
            if self.optional { b"optional" } else { b"required" },
        ]
    }

    pub fn label(&self) -> String {
        if self.flag == "--lib" || self.is_doc() {
            format!("{} · {}", self.package, &self.flag[2..])
        } else {
            format!("{} · {} {}", self.package, &self.flag[2..], self.name)
        }
    }

    pub fn is_doc(&self) -> bool {
        self.flag == "--doc"
    }

    pub fn configure(&self, cmd: &mut Command) {
        cmd.args(["test", "--color", "never", "--package", &self.id, self.flag]);
        if self.flag != "--lib" && !self.is_doc() {
            cmd.arg(&self.name);
        }
        cmd.arg("--");
    }
}

#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    id: String,
    #[serde(default)]
    manifest_path: PathBuf,
    targets: Vec<ManifestTarget>,
}

#[derive(Deserialize)]
struct ManifestTarget {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
    test: bool,
    doctest: bool,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

pub(super) fn targets(raw: &str, root: &Path, in_container: bool) -> io::Result<Vec<CargoTarget>> {
    // devcontainer may prepend its own progress lines. Cargo emits a single JSON object.
    let metadata = raw
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Metadata>(line).ok())
        .ok_or_else(|| io::Error::other("Invalid Cargo metadata."))?;
    let workspace = if in_container { root.to_path_buf() } else { metadata.workspace_root.clone() };
    let workspace = workspace.canonicalize().unwrap_or(workspace);
    // Cargo may retain the caller's spelling (e.g. RUNNER~1 or different
    // casing) while the active folder uses its canonical name. Rebase only
    // the workspace prefix. Keep every descendant for inspect_local to
    // check, including links. Never resolve a supplied source up front.
    let local_path = |path: PathBuf| {
        if in_container || metadata.workspace_root.is_absolute() {
            if let Ok(relative) = path.strip_prefix(&metadata.workspace_root) {
                if relative.components().all(|c| matches!(c, std::path::Component::Normal(_))) {
                    return workspace.join(relative);
                }
                return PathBuf::new();
            }
        }
        if in_container {
            PathBuf::new()
        } else {
            path
        }
    };
    let mut result = Vec::new();
    for package in metadata.packages {
        let manifest = local_path(package.manifest_path);
        for target in package.targets {
            let Some(flag) = target.kind.iter().find_map(|kind| match kind.as_str() {
                "lib" | "rlib" | "proc-macro" | "dylib" | "cdylib" | "staticlib" => Some("--lib"),
                "bin" => Some("--bin"),
                "test" => Some("--test"),
                "example" => Some("--example"),
                "bench" => Some("--bench"),
                _ => None,
            }) else {
                continue;
            };
            let source = local_path(target.src_path);
            for flag in [target.test.then_some(flag), target.doctest.then_some("--doc")]
                .into_iter()
                .flatten()
            {
                result.push(CargoTarget {
                    package: package.name.clone(),
                    id: package.id.clone(),
                    flag,
                    name: target.name.clone(),
                    workspace: workspace.clone(),
                    source: source.clone(),
                    manifest: manifest.clone(),
                    optional: !target.required_features.is_empty(),
                });
            }
        }
    }
    Ok(result)
}

pub(super) fn doc_filters<'a>(listing: &str, selected: &[&'a str]) -> io::Result<Vec<&'a str>> {
    let names = listing.lines().filter_map(|s| s.strip_suffix(": test")).collect::<Vec<_>>();
    let mut filters = Vec::new();
    for name in selected {
        let filter = name.split_whitespace().rev().find(|word| {
            names.iter().all(|other| !other.contains(word) || selected.contains(other))
        });
        if let Some(word) = filter.filter(|_| names.contains(name)) {
            if !filters.contains(&word) {
                filters.push(word);
            }
        } else {
            return Err(io::Error::other("rustdoc cannot isolate these examples. Discover again or select the entire doctest group."));
        }
    }
    Ok(filters)
}

fn libtest_line(line: &str, discover: bool) -> Option<(&str, Status)> {
    let (name, status) = if discover {
        (line.strip_suffix(": test")?, Status::Ready)
    } else {
        let line = line.strip_prefix("test ")?;
        // The reason in #[ignore = "..."] may itself contain a separator
        // and even end with an apparent result such as " ... ok".
        let (name, status) = line
            .split_once(" ... ")
            .filter(|(name, status)| {
                !name.strip_suffix(" - should panic").unwrap_or(name).contains(' ')
                    && status.starts_with("ignored, ")
            })
            .or_else(|| line.rsplit_once(" ... "))?;
        let status = match status {
            "ok" => Status::Passed,
            "FAILED" => Status::Failed,
            "ignored" => Status::Skipped,
            _ if status.starts_with("ignored, ") => Status::Skipped,
            _ => return None,
        };
        // The pretty printer adds this label only when reporting results.
        (name.strip_suffix(" - should panic").unwrap_or(name), status)
    };
    (!name.is_empty()).then_some((name, status))
}

pub(super) fn parse(
    target: &Arc<CargoTarget>,
    stdout: &str,
    discover: bool,
    tests: &mut Cases,
) -> bool {
    let id =
        |name: &str| TestId { target: super::Target::Cargo(target.clone()), name: name.into() };
    let mut results = true;
    let mut unique = true;
    let mut current = None;
    let mut lines = stdout.lines().peekable();
    while let Some(line) = lines.next() {
        // Captured test stdout may itself contain lines resembling another libtest result.
        if matches!(line, "successes:" | "failures:") {
            results = false;
            current = None;
        } else if line.starts_with("running ")
            && (line.ends_with(" tests") || line.ends_with(" test"))
        {
            results = true;
        } else if results {
            if let Some((name, status)) = libtest_line(line, discover) {
                unique &= tests.insert(id(name), Case { status, ..Case::default() }).is_none();
            }
        } else if let Some(name) =
            line.strip_prefix("---- ").and_then(|s| s.strip_suffix(" stdout ----"))
        {
            current = Some(id(name));
        } else if let (Some(key), Some((_, panic))) = (&current, line.rsplit_once(" panicked at "))
        {
            let Some(case) = tests.get_mut(key).filter(|c| c.status == Status::Failed) else {
                continue;
            };
            let source = panic.strip_suffix(':').and_then(|s| {
                let (prefix, _) = s.rsplit_once(':')?;
                let (path, line) = prefix.rsplit_once(':')?;
                Some(Source { path: target.workspace.join(path), line: line.parse().ok()? })
            });
            let message = lines.peek().copied().filter(|s| !s.is_empty()).unwrap_or(panic);
            case.failure = Some(Failure { message: message.chars().take(1024).collect(), source });
        }
    }
    unique
}

pub(super) fn locate(root: &Path, tests: &mut Cases, pin: bool) {
    let mut groups = BTreeMap::<_, BTreeMap<&str, &mut Case>>::new();
    for (id, case) in tests {
        let super::Target::Cargo(target) = &id.target else { continue };
        if target.is_doc() {
            if let Some((file, suffix)) = id.name.split_once(" - ") {
                if let Some(line) = suffix
                    .rsplit_once("(line ")
                    .and_then(|(_, s)| s.strip_suffix(')'))
                    .and_then(|s| s.parse().ok())
                {
                    case.source = Some(Source { path: target.workspace.join(file), line });
                }
            }
        } else {
            groups.entry(target).or_default().insert(&id.name, case);
        }
    }
    if groups.is_empty() {
        return;
    }
    let Some((grammar, _)) = vsr_syntax::grammar_spec(vsr_core::LanguageId::Rust) else { return };
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&grammar).is_err() {
        return;
    }
    // Navigation is optional. Do not spend unbounded time or RAM parsing generated sources.
    let mut budget = 16 * 1024 * 1024;
    for (target, mut cases) in groups {
        let mut catalog = pin.then(|| Catalog::new(target.clone()));
        locate_functions(root, &target.source, &mut cases, &mut parser, &mut budget, &mut catalog);
        if let Some(catalog) = catalog.and_then(|c| c.finish(root, cases.len(), &mut budget)) {
            let catalog = Arc::new(catalog);
            for case in cases.into_values() {
                case.cargo_catalog = Some(catalog.clone());
            }
        }
    }
}

fn locate_functions(
    root: &Path,
    source: &Path,
    cases: &mut BTreeMap<&str, &mut Case>,
    parser: &mut tree_sitter::Parser,
    budget: &mut u64,
    catalog: &mut Option<Catalog>,
) {
    let Some(base) = source.parent() else { return };
    let mut files = vec![(source.to_path_buf(), base.to_path_buf(), String::new())];
    while let Some((file, base, prefix)) = files.pop() {
        if *budget == 0 {
            break;
        }
        let Some((path, bytes)) = file::read(root, &file, budget) else {
            *catalog = None;
            continue;
        };
        let Some(tree) = parser.parse(&bytes, None) else {
            *catalog = None;
            continue;
        };
        if tree.root_node().has_error()
            || catalog.as_mut().is_some_and(|c| !c.record(&path, &bytes))
        {
            *catalog = None;
        }
        let mut scopes = vec![(tree.root_node(), base, prefix)];
        while let Some((scope, dir, prefix)) = scopes.pop() {
            let mut cursor = scope.walk();
            for node in scope.named_children(&mut cursor) {
                if node.kind() == "inner_attribute_item" && !file::standard_inner(node, &bytes) {
                    *catalog = None;
                }
                if !matches!(node.kind(), "function_item" | "mod_item") {
                    continue;
                }
                let Some(name) = node.child_by_field_name("name") else { continue };
                let Ok(ident) = name.utf8_text(&bytes) else { continue };
                let ident = ident.strip_prefix("r#").unwrap_or(ident);
                let full = format!("{prefix}{ident}");
                if node.kind() == "function_item" {
                    if let Some(case) = cases.get_mut(full.as_str()) {
                        let source =
                            Source { path: path.clone(), line: name.start_position().row + 1 };
                        if catalog.as_mut().is_some_and(|c| !c.insert(full, node, &bytes, &source))
                        {
                            *catalog = None;
                        }
                        case.source = Some(source);
                    } else if catalog.is_some() && file::start(node, &bytes, true).is_some() {
                        // A direct #[test] in this module is missing from the listing.
                        *catalog = None;
                    }
                    continue;
                }
                let prefix = format!("{full}::");
                if !cases
                    .range(prefix.as_str()..)
                    .next()
                    .is_some_and(|(s, _)| s.starts_with(&prefix))
                {
                    continue;
                }
                let nested = dir.join(ident);
                if catalog.is_some() && file::start(node, &bytes, false).is_none() {
                    *catalog = None;
                }
                if let Some(body) = node.child_by_field_name("body") {
                    scopes.push((body, nested, prefix));
                } else {
                    let direct = nested.with_extension("rs");
                    let path = if direct.is_file() { direct } else { nested.join("mod.rs") };
                    files.push((path, nested, prefix));
                }
            }
        }
    }
}
