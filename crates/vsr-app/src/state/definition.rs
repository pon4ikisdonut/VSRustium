//! F12 and Peek share the same source identity, target checks and navigation.
//! Only the selected row can initiate a disk read. A new selection drops the
//! old receiver, so a delayed preview can never navigate to the previous row.
pub(crate) mod rust;
pub(crate) mod symbols;
mod target;

use super::*;
use crate::lsp_host::{position_to_lsp, LspSession};
use target::{key, Loaded, Target};
use tokio::sync::{oneshot, Semaphore};
use vsr_lsp::client::{Navigation, MAX_DEFINITIONS};

type Version = (DocumentId, u64);

pub(crate) struct Picker {
    pub(crate) session: LspSession,
    source: PathBuf,
    version: Version,
    pub(crate) request: u64,
    pub(crate) kind: Navigation,
    peek: bool,
    pub(crate) rust_root: Option<PathBuf>,
    expected: HashMap<PathBuf, Version>,
    pub(crate) targets: Vec<Target>,
    pub(crate) truncated: bool,
    pub(crate) selected: usize,
    pub(crate) preview: Option<Preview>,
    pub(crate) error: Option<String>,
    opening: bool,
    pending: Option<oneshot::Receiver<Result<Loaded, String>>>,
    gate: Arc<Semaphore>,
}

pub(crate) struct Preview {
    pub(crate) lines: Vec<(usize, String)>,
    /// UTF-8 byte offsets in the displayed fragment, with one LF between rows.
    pub(crate) spans: Vec<vsr_syntax::HighlightSpan>,
    // Display text before the target, including clipping and expanded tabs.
    pub(crate) prefix: String,
    pub(crate) position: Position,
    pub(crate) dirty: bool,
    snapshot: Option<FileSnapshot>,
}

impl Picker {
    fn current(&self, state: &VsrAppState) -> bool {
        state.active_doc().is_some_and(|doc| {
            doc.path.as_ref() == Some(&self.source)
                && (doc.id, doc.version) == self.version
                && doc.language == self.session.language
        }) && state.lsp_host.definition_current(&self.session, &self.source)
            && self
                .rust_root
                .as_ref()
                .is_none_or(|root| state.rust_reference_scope(&self.session, &self.source, root))
    }

    fn target_current(&self, state: &VsrAppState, target: &Target) -> bool {
        let tab = state.definition_tab(&target.path);
        if self.rust_root.is_some()
            && tab.is_some_and(|(_, doc)| {
                doc.has_journal()
                    || doc.language != LanguageId::Rust
                    || doc
                        .path
                        .as_ref()
                        .is_none_or(|path| !state.lsp_host.definition_current(&self.session, path))
            })
        {
            return false;
        }
        let current = tab.map(|(_, doc)| (doc.id, doc.version));
        current == self.expected.get(&target.path).copied()
    }
}

impl VsrAppState {
    pub(crate) fn request_definition(&mut self, peek: bool) {
        self.request_navigation(Navigation::Definition, peek);
    }

    pub(crate) fn request_navigation(&mut self, kind: Navigation, peek: bool) {
        // Even a refused request supersedes a pending automatic jump.
        self.definition_picker = None;
        let Some(id) = self.active_tab else { return };
        let Some(TabContent::Editor(doc)) =
            self.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.content)
        else {
            return;
        };
        let Some(path) = doc.path.clone() else {
            self.toast(NotificationLevel::Info, "Open a file to use language navigation");
            return;
        };
        let Some(pos) = position_to_lsp(&doc.buffer, doc.cursor_position()) else {
            self.toast(NotificationLevel::Warning, "The cursor has no valid UTF-16 position");
            return;
        };
        let Some(client) = self.lsp_host.document_client(&path, doc.language) else {
            self.toast(NotificationLevel::Info, "No running LSP server for this language");
            return;
        };
        if !client.supports_navigation(kind) {
            self.toast(
                NotificationLevel::Info,
                format!("No UTF-16 {} provider for this file", name(kind)),
            );
            return;
        }
        // A prior command in this input batch may not have painted yet.
        if doc.has_journal() {
            let edits = crate::lsp_host::journal_to_wire(doc.take_journal());
            self.lsp_host.did_change_lazy(
                &path,
                doc.language,
                Self::wire_version(doc.version),
                edits,
                || doc.buffer.text(),
            );
        }
        let version = (doc.id, doc.version);
        let Some((request, session)) =
            self.lsp_host.request_goto_definition(&path, doc.language, pos, kind)
        else {
            self.toast(NotificationLevel::Info, "No running LSP server for this language");
            return;
        };
        let expected = self
            .tabs
            .iter()
            .filter_map(|tab| {
                let TabContent::Editor(doc) = &tab.content else { return None };
                Some((key(doc.path.as_deref()?), (doc.id, doc.version)))
            })
            .collect();
        self.hover_popup = None;
        self.completion_popup = Default::default();
        self.signature_help = None;
        self.definition_picker = Some(Picker {
            session,
            source: path,
            version,
            request,
            kind,
            peek,
            rust_root: None,
            expected,
            targets: vec![],
            truncated: false,
            selected: 0,
            preview: None,
            error: None,
            opening: false,
            pending: None,
            gate: Arc::new(Semaphore::new(1)),
        });
    }

    fn definition_tab(&self, path: &Path) -> Option<(u64, &EditorDocument)> {
        self.tabs.iter().find_map(|tab| {
            let TabContent::Editor(doc) = &tab.content else { return None };
            (key(doc.path.as_deref()?) == path).then_some((tab.id, doc.as_ref()))
        })
    }

    pub(super) fn receive_definitions(
        &mut self,
        request: u64,
        source: &Path,
        result: Result<Vec<LspLocation>, String>,
    ) {
        let Some(picker) = &self.definition_picker else { return };
        if picker.request != request || picker.source != source || !picker.targets.is_empty() {
            return;
        }
        if !picker.current(self) {
            self.definition_picker = None;
            return;
        }
        let mut picker = self.definition_picker.take().expect("checked above");
        let label = name(picker.kind);
        let locations = match result {
            Ok(locations) if locations.is_empty() => {
                // In particular, rust-analyzer may reply before Cargo metadata
                // and source roots are ready. Never queue a delayed cursor jump.
                let busy = self
                    .lsp_host
                    .document_client(source, picker.session.language)
                    .is_some_and(|client| client.has_background_work());
                let message = if busy {
                    format!("Language server is busy. Try finding the {label} again shortly.")
                } else {
                    format!("No {label} found")
                };
                self.toast(NotificationLevel::Info, message);
                return;
            }
            Ok(locations) => locations,
            Err(error) => {
                self.toast(
                    NotificationLevel::Error,
                    format!("Cannot find {label}. {}", error.chars().take(240).collect::<String>()),
                );
                return;
            }
        };
        let direct = !picker.peek && locations.len() == 1;
        picker.truncated = locations.len() > MAX_DEFINITIONS;
        for loc in locations.into_iter().take(MAX_DEFINITIONS) {
            let Some(target) = Target::from_location(loc, &self.folders, direct) else { continue };
            if !picker.targets.iter().any(|t| t.path == target.path && t.range == target.range) {
                picker.targets.push(target);
            }
        }
        if picker.targets.is_empty() {
            self.toast(
                NotificationLevel::Warning,
                format!("No local {label} available in this workspace"),
            );
            return;
        }
        self.definition_picker = Some(picker);
        self.select_definition(0, direct);
    }

    pub(crate) fn select_definition(&mut self, index: usize, open: bool) {
        let Some(mut picker) = self.definition_picker.take() else { return };
        let Some(target) = picker.targets.get(index).cloned() else { return };
        if !picker.current(self) || !picker.target_current(self, &target) {
            return;
        }
        // Repeated Enter while verifying the reviewed bytes must not
        // replace a checked open with a second, unchecked one.
        if picker.opening && index == picker.selected {
            self.definition_picker = Some(picker);
            return;
        }
        // A Rust location is only opened after this exact row was previewed.
        // Double-clicking an unchecked row starts the preview first.
        let open = open
            && (picker.rust_root.is_none()
                || (index == picker.selected && picker.preview.is_some()));
        let expected = picker
            .preview
            .as_ref()
            .filter(|_| open && index == picker.selected)
            .and_then(|p| p.snapshot);
        let memory =
            self.definition_tab(&target.path).map(|(_, doc)| (doc.buffer.clone(), doc.is_dirty()));
        picker.selected = index;
        picker.opening = open;
        picker.error = None;
        picker.preview = None;
        let (mut tx, rx) = oneshot::channel();
        picker.pending = Some(rx);
        let gate = Arc::clone(&picker.gate);
        let references = picker.rust_root.is_some();
        let verify_open = picker.kind != Navigation::Definition && memory.is_some();
        self.definition_picker = Some(picker);
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let load = async move {
                let permit = gate.acquire_owned().await;
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    if (references || verify_open) && !target::regular(&target.path) {
                        return Err("Expected a regular local file without links.".into());
                    }
                    let result = target.load(memory, expected, open);
                    if references && (result.is_err() || !target::regular(&target.path)) {
                        return Err("Cannot verify this Rust location. Refresh Code Lenses.".into());
                    }
                    result
                })
                .await
                .unwrap_or_else(|_| Err("Location preview interrupted".into()))
            };
            // Count time waiting behind another blocking file check too.
            let result = tokio::select! {
                biased;
                _ = tx.closed() => return,
                result = load => result,
                _ = tokio::time::sleep(std::time::Duration::from_secs(5)), if references =>
                    Err("Rust location check timed out.".into()),
            };
            if tx.send(result).is_ok() {
                if let Some(cb) = repaint {
                    cb();
                }
            }
        });
    }

    /// Escape is checked before polling, even when a direct jump completes in
    /// the very same frame. Only validated bytes can create a new editor.
    pub(crate) fn poll_definition(&mut self) {
        let Some(mut picker) = self.definition_picker.take() else { return };
        if !picker.current(self) {
            return;
        }
        if let Some(target) = picker.targets.get(picker.selected) {
            if !picker.target_current(self, target) {
                return;
            }
        }
        if let Some(mut pending) = picker.pending.take() {
            match pending.try_recv() {
                Ok(Ok(Loaded::Preview(preview))) => picker.preview = Some(preview),
                Ok(Ok(Loaded::Jump(position, file))) => {
                    let origin = self.active_tab;
                    if let Some((path, bytes, snapshot)) = file {
                        if picker.rust_root.is_some()
                            && (key(&path) != picker.targets[picker.selected].path
                                || LanguageId::from_path(&path) != LanguageId::Rust
                                || !self.lsp_host.owns(&picker.session, &path))
                        {
                            return;
                        }
                        self.register_file(path, &bytes, snapshot);
                    } else if let Some((id, _)) =
                        self.definition_tab(&picker.targets[picker.selected].path)
                    {
                        self.select_tab(id);
                    } else {
                        return;
                    }
                    self.jump_to(origin, position);
                    return;
                }
                Ok(Err(err)) => picker.error = Some(err),
                Err(oneshot::error::TryRecvError::Empty) => picker.pending = Some(pending),
                Err(oneshot::error::TryRecvError::Closed) => {
                    picker.error = Some("Location preview interrupted".into())
                }
            }
        }
        self.definition_picker = Some(picker);
    }
}

fn name(kind: Navigation) -> &'static str {
    match kind {
        Navigation::Definition => "definition",
        Navigation::TypeDefinition => "type definition",
        Navigation::Implementation => "implementation",
    }
}
