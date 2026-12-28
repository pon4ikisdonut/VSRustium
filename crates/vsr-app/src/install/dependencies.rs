//! Inspect package relationships without fetching or activating anything.
//! Only required dependencies participate in the graph. Pack members are suggestions.
use super::{
    lock_for_host, managed, read_manifest, valid_id, workspace::disabled_label, PackageLock,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use vsr_lsp::{ExtensionManifest, ExtensionRegistry, ExtensionSource};

const MAX_IDS: usize = 256;
const MAX_EDGES: usize = 1024;
const MAX_DEPTH: usize = 32;
const REQUIRED: &str = "extensionDependencies";
const PACK: &str = "extensionPack";

fn ids(value: Option<&Value>, field: &str) -> Result<Vec<String>> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let list = value.as_array().with_context(|| format!("Expected an array in {field}"))?;
    ensure!(list.len() <= MAX_IDS, "{field} exceeds {MAX_IDS} entries");
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for item in list {
        let id = item
            .as_str()
            .filter(|id| valid_id(id))
            .with_context(|| format!("Expected publisher.name IDs in {field}"))?;
        if seen.insert(id.to_ascii_lowercase()) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

#[derive(Clone, Default)]
pub(crate) struct Declarations {
    pub required: Vec<String>,
    pub pack: Vec<String>,
}

impl Declarations {
    pub fn read(manifest: &ExtensionManifest) -> Result<Self> {
        Ok(Self {
            required: ids(manifest.extra.get(REQUIRED), REQUIRED)?,
            pack: ids(manifest.extra.get(PACK), PACK)?,
        })
    }

    pub fn present(manifest: &ExtensionManifest) -> bool {
        manifest.extra.contains_key(REQUIRED) || manifest.extra.contains_key(PACK)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Installed,
    Code,
    Disabled(&'static str),
    Missing,
    External,
    Unmanaged,
    Cycle,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Installed | Self::Code => "Installed",
            Self::Disabled(label) => label,
            Self::Missing => "Missing",
            Self::External => "VS Code only",
            Self::Unmanaged => "Unmanaged or ambiguous",
            Self::Cycle => "Dependency cycle",
        }
    }

    pub fn available(self) -> bool {
        matches!(self, Self::Installed | Self::Code)
    }
}

#[derive(Debug)]
pub(crate) struct Entry {
    pub id: String,
    pub status: Status,
    pub via: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Report {
    pub required: Vec<Entry>,
    pub pack: Vec<Entry>,
}

impl Report {
    pub fn check(&self) -> Result<()> {
        if let Some(blocker) = self.required.iter().find(|entry| !entry.status.available()) {
            anyhow::bail!(
                "{} — {}. Check the dependencies in Extensions and refresh.",
                blocker.id,
                blocker.status.label()
            );
        }
        Ok(())
    }

    /// Recheck under shared package locks before trust confirmation. A different
    /// window may have disabled, removed or replaced a dependency since discovery.
    pub fn lock_required(
        &self,
        data: &Path,
        registry: &ExtensionRegistry,
    ) -> Result<Vec<PackageLock>> {
        self.check()?;
        let mut locks = Vec::new();
        for entry in &self.required {
            let ext =
                registry.local(&entry.id).context("Refresh Extensions to check dependencies")?;
            ensure!(
                registry.is_enabled(ext) && managed(data, ext),
                "Unavailable dependency {}",
                entry.id
            );
            locks.push(
                lock_for_host(data, &ext.path)?.context("Dependency is outside the registry")?,
            );
            ensure!(
                read_manifest(&ext.path)? == ext.manifest,
                "{} changed. Refresh Extensions and try again.",
                entry.id
            );
        }
        Ok(locks)
    }
}

struct Package {
    status: Status,
    required: Option<Value>,
}

/// Snapshot only the references and availability of an installed package.
/// No file reads, full package clones, registry requests or extension code.
pub(crate) struct Snapshot {
    root: String,
    refs: Result<Declarations>,
    packages: HashMap<String, Package>,
}

impl Snapshot {
    pub fn capture(
        data: &Path,
        registry: &ExtensionRegistry,
        manifest: &ExtensionManifest,
    ) -> Self {
        let refs = Declarations::read(manifest);
        let required = refs.as_ref().is_ok_and(|r| !r.required.is_empty());
        let mut packages = HashMap::new();
        if required || refs.as_ref().is_ok_and(|r| !r.pack.is_empty()) {
            for ext in registry.extensions() {
                let key = ext.id.to_ascii_lowercase();
                if ext.source == ExtensionSource::VsCodeReadOnly {
                    packages
                        .entry(key)
                        .or_insert(Package { status: Status::External, required: None });
                    continue;
                }
                let status = if !managed(data, ext)
                    || packages.get(&key).is_some_and(|p| p.status != Status::External)
                {
                    Status::Unmanaged
                } else if let Some(label) = disabled_label(registry, ext) {
                    Status::Disabled(label)
                } else if ext.manifest.extra.contains_key("main")
                    || ext.manifest.extra.contains_key("browser")
                {
                    Status::Code
                } else {
                    Status::Installed
                };
                let links = if required && status.available() {
                    ext.manifest.extra.get(REQUIRED).cloned()
                } else {
                    None
                };
                packages.insert(key, Package { status, required: links });
            }
        }
        Self { root: manifest.id(), refs, packages }
    }

    pub fn resolve(self) -> Result<Report> {
        let Self { root, refs, packages } = self;
        let refs = refs?;
        let mut walk = Walk {
            packages: &packages,
            stack: vec![root],
            rows: Vec::new(),
            visited: HashMap::new(),
            edges: 0,
        };
        for id in refs.required {
            walk.visit(id)?;
        }
        let pack = refs
            .pack
            .into_iter()
            .map(|id| {
                let status =
                    packages.get(&id.to_ascii_lowercase()).map_or(Status::Missing, |p| p.status);
                Entry { id, status, via: None }
            })
            .collect();
        Ok(Report { required: walk.rows, pack })
    }
}

struct Walk<'a> {
    packages: &'a HashMap<String, Package>,
    stack: Vec<String>,
    rows: Vec<Entry>,
    visited: HashMap<String, usize>,
    edges: usize,
}

impl Walk<'_> {
    fn visit(&mut self, id: String) -> Result<()> {
        self.edges += 1;
        ensure!(self.edges <= MAX_EDGES, "Dependency graph exceeds {MAX_EDGES} links");
        let key = id.to_ascii_lowercase();
        let cycle = self.stack.iter().any(|parent| parent.eq_ignore_ascii_case(&id));
        if let Some(&index) = self.visited.get(&key) {
            if cycle {
                self.rows[index].status = Status::Cycle;
                self.rows[index].via = self.stack.last().cloned();
            }
            return Ok(());
        }
        ensure!(self.stack.len() <= MAX_DEPTH, "Dependency chain exceeds {MAX_DEPTH} levels");
        ensure!(self.rows.len() < MAX_IDS, "More than {MAX_IDS} required dependencies");
        let package = self.packages.get(&key);
        let status =
            if cycle { Status::Cycle } else { package.map_or(Status::Missing, |p| p.status) };
        self.visited.insert(key, self.rows.len());
        let via = if self.stack.len() > 1 { self.stack.last().cloned() } else { None };
        self.rows.push(Entry { id: id.clone(), status, via });
        if status.available() {
            let children = ids(package.and_then(|p| p.required.as_ref()), REQUIRED)
                .with_context(|| format!("Invalid dependencies in {id}"))?;
            self.stack.push(id);
            for child in children {
                self.visit(child)?;
            }
            self.stack.pop();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vsr_lsp::InstalledExtension;

    fn fixture(name: &str, required: &[&str], pack: &[&str]) -> ExtensionManifest {
        serde_json::from_value(json!({
            "publisher": "test", "version": "1.0.0", "name": name,
            "extensionDependencies": required, "extensionPack": pack
        }))
        .unwrap()
    }

    fn add(registry: &mut ExtensionRegistry, name: &str, required: &[&str], enabled: bool) {
        let manifest = fixture(name, required, &[]);
        let id = manifest.id();
        let package = InstalledExtension {
            id: id.clone(),
            source: ExtensionSource::VsRustium,
            manifest,
            path: Path::new("data/extensions").join(&id),
            enabled,
        };
        registry.update_local(&id, Some(package));
    }

    fn report(registry: &ExtensionRegistry, root: &ExtensionManifest) -> Result<Report> {
        Snapshot::capture(Path::new("data"), registry, root).resolve()
    }

    #[test]
    fn required_graph_deduplicates_diamonds_and_keeps_pack_members_optional() {
        let mut registry = ExtensionRegistry::new();
        let root =
            fixture("root", &["Test.A", "test.a", "test.b"], &["test.optional", "TEST.Optional"]);
        add(&mut registry, "a", &["test.common"], true);
        add(&mut registry, "b", &["test.COMMON"], true);
        add(&mut registry, "common", &[], true);
        let view = report(&registry, &root).unwrap();
        assert!(view.check().is_ok());
        assert_eq!(view.required.len(), 3);
        assert_eq!(view.required[1].via.as_deref(), Some("Test.A"));
        assert_eq!(view.pack.len(), 1);
        assert_eq!(view.pack[0].status, Status::Missing);
        add(&mut registry, "common", &[], false);
        let view = report(&registry, &root).unwrap();
        assert!(view.check().is_err());
        assert_eq!(view.required[1].status, Status::Disabled("Disabled (Profile)"));
        registry.update_local("test.common", None);
        assert_eq!(report(&registry, &root).unwrap().required[1].status, Status::Missing);
    }

    #[test]
    fn cycles_are_reported_for_self_root_and_nested_loops() {
        let mut registry = ExtensionRegistry::new();
        let root = fixture("root", &["test.a"], &[]);
        add(&mut registry, "a", &["test.b"], true);
        for closing_edge in ["test.b", "test.A", "TEST.Root"] {
            add(&mut registry, "b", &[closing_edge], true);
            let view = report(&registry, &root).unwrap();
            let cycle = view.required.iter().find(|e| e.status == Status::Cycle).unwrap();
            assert!(cycle.id.eq_ignore_ascii_case(closing_edge));
            assert_eq!(cycle.via.as_deref(), Some("test.b"));
            assert!(view.check().is_err());
        }
        let root = fixture("root", &["test.root"], &[]);
        assert_eq!(report(&registry, &root).unwrap().required[0].status, Status::Cycle);
    }

    #[test]
    fn external_copy_never_satisfies_a_required_dependency() {
        let mut registry = ExtensionRegistry::new();
        let root = fixture("root", &["test.dependency"], &[]);
        let manifest = fixture("dependency", &[], &[]);
        let id = manifest.id();
        registry.update_local(
            &id,
            Some(InstalledExtension {
                id: id.clone(),
                manifest,
                source: ExtensionSource::VsCodeReadOnly,
                enabled: true,
                path: "external".into(),
            }),
        );
        let view = report(&registry, &root).unwrap();
        assert_eq!(view.required[0].status, Status::External);
        assert!(view.check().is_err());
        add(&mut registry, "dependency", &[], true);
        assert!(report(&registry, &root).unwrap().check().is_ok());
        registry.update_local(&id, None);
        assert_eq!(report(&registry, &root).unwrap().required[0].status, Status::External);
    }

    #[test]
    fn malformed_ids_arrays_and_excessive_chains_are_rejected() {
        let mut root = fixture("root", &[], &[]);
        for field in [REQUIRED, PACK] {
            for value in [
                json!(null),
                json!("test.a"),
                json!([22]),
                json!(["bad/../id"]),
                json!(["test.id?q"]),
                json!(["test."]),
                json!(vec!["test.a"; MAX_IDS + 1]),
            ] {
                root.extra.insert(field.to_owned(), value);
                assert!(Declarations::read(&root).is_err());
            }
            root.extra.remove(field);
        }
        let mut registry = ExtensionRegistry::new();
        let root = fixture("root", &["test.depth0"], &[]);
        for depth in 0..MAX_DEPTH {
            add(
                &mut registry,
                &format!("depth{depth}"),
                &[&format!("test.depth{}", depth + 1)],
                true,
            );
        }
        assert!(report(&registry, &root).is_err());
    }
}
