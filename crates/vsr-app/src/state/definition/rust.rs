//! Translate a typed rust-analyzer reference list to checked Peek targets.
//! Paths are filtered off the UI thread, before they can become visible.
use super::*;
use vsr_lsp::client::lens::References;

pub(crate) struct Review {
    pub(crate) root: PathBuf,
    folders: Vec<PathBuf>,
    expected: HashMap<PathBuf, Version>,
}

pub(crate) struct Scope {
    roots: [(PathBuf, String); 1],
    folders: Vec<PathBuf>,
}

pub(crate) struct Targets {
    items: Vec<Target>,
    incomplete: bool,
}

impl Targets {
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }
}

impl Review {
    pub(crate) fn capture(
        state: &VsrAppState,
        session: &LspSession,
        source: &Path,
    ) -> Option<Self> {
        let root = state
            .folders
            .iter()
            .map(|(root, _)| root)
            .filter(|r| source.starts_with(r))
            .max_by_key(|r| r.components().count())?;
        if !state.rust_reference_scope(session, source, root) {
            return None;
        }
        let expected = state
            .tabs
            .iter()
            .filter_map(|tab| {
                let TabContent::Editor(doc) = &tab.content else { return None };
                Some((key(doc.path.as_deref()?), (doc.id, doc.version)))
            })
            .collect();
        Some(Self {
            root: root.clone(),
            folders: state.folders.iter().map(|(p, _)| key(p)).collect(),
            expected,
        })
    }

    pub(crate) fn scope(&self) -> Scope {
        Scope { roots: [(key(&self.root), String::new())], folders: self.folders.clone() }
    }
}

impl Scope {
    pub(crate) fn filter(&self, references: References) -> Targets {
        let mut items = Vec::<Target>::new();
        let count = references.locations.len();
        for loc in references.locations {
            let Some(target) = Target::scoped(loc, &self.roots, LanguageId::Rust) else {
                continue;
            };
            if self
                .folders
                .iter()
                .filter(|r| target.path.starts_with(r))
                .max_by_key(|r| r.components().count())
                != Some(&self.roots[0].0)
                || items.iter().any(|t| t.path == target.path && t.range == target.range)
            {
                continue;
            }
            items.push(target);
            if items.len() == MAX_DEFINITIONS {
                break;
            }
        }
        // The server can return the same implementations in a different
        // order on every request. Keep the chooser predictable across visits.
        items.sort_by(|a, b| {
            (&a.path, a.range.start, a.range.end).cmp(&(&b.path, b.range.start, b.range.end))
        });
        Targets { incomplete: references.incomplete || items.len() != count, items }
    }
}

impl VsrAppState {
    pub(crate) fn open_rust_references(
        &mut self,
        review: Review,
        session: LspSession,
        targets: Targets,
        request: u64,
    ) {
        let Some(doc) = self.active_doc() else { return };
        let Some(source) = doc.path.clone() else { return };
        if !self.rust_reference_scope(&session, &source, &review.root)
            || review.expected.get(&key(&source)) != Some(&(doc.id, doc.version))
        {
            return;
        }
        if targets.items.is_empty() {
            self.toast(
                NotificationLevel::Info,
                "No local Rust locations in this folder for this lens.",
            );
            return;
        }
        self.definition_picker = Some(Picker {
            session,
            source,
            version: (doc.id, doc.version),
            request,
            kind: vsr_lsp::client::Navigation::Definition,
            peek: true,
            rust_root: Some(review.root),
            expected: review.expected,
            targets: targets.items,
            truncated: targets.incomplete,
            selected: 0,
            preview: None,
            error: None,
            opening: false,
            pending: None,
            gate: Arc::new(Semaphore::new(1)),
        });
        self.select_definition(0, false);
    }
}
