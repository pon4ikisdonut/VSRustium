//! Negotiate once on the first folder. A server that cannot share a workspace
//! gets one session for each additional folder with an open document.
use super::{
    LanguageId, LspClient, LspHost, LspServerState, LspSession, Path, PathBuf, VsrAppState,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use vsr_editor::EditorDocument;

// Keep the original language-wide process at slot 0. Folder indices are
// stable until set_folders invalidates all lifespan tokens.
pub(super) type ServerKey = (LanguageId, usize);
type NamedFolders = Vec<(String, String)>;
const MAX_PROCESSES_PER_LANGUAGE: usize = 8;

#[derive(Default)]
pub(super) struct Routes {
    slots: HashMap<PathBuf, usize>,
    split: HashSet<LanguageId>,
    secondary: HashMap<ServerKey, LspServerState>,
}

impl Routes {
    pub(super) fn new(folders: &[(PathBuf, String)]) -> Self {
        Self {
            slots: folders.iter().enumerate().map(|(i, (p, _))| (p.clone(), i)).collect(),
            ..Self::default()
        }
    }

    pub(super) fn same_roots(&self, folders: &[(PathBuf, String)]) -> bool {
        self.slots.len() == folders.len()
            && folders.iter().enumerate().all(|(i, (p, _))| self.slots.get(p) == Some(&i))
    }

    pub(super) fn clear_sessions(&mut self) {
        self.split.clear();
        self.secondary.clear();
    }

    pub(super) fn forget_language(&mut self, lang: LanguageId) {
        self.split.remove(&lang);
        self.secondary.retain(|k, _| k.0 != lang);
    }

    fn key(&self, path: &Path, lang: LanguageId) -> Option<ServerKey> {
        if !self.split.contains(&lang) {
            return Some((lang, 0));
        }
        path.ancestors().find_map(|dir| self.slots.get(dir).map(|&slot| (lang, slot)))
    }
}

impl LspSession {
    pub(super) fn key(&self) -> ServerKey {
        (self.language, self.slot)
    }
}

impl LspHost {
    pub(super) fn in_workspace(&self, path: &Path) -> bool {
        let Some(root) = self.root_path.as_ref() else { return false };
        if self.routes.slots.is_empty() {
            return path.starts_with(root);
        }
        path.ancestors().any(|dir| self.routes.slots.contains_key(dir))
    }

    pub(super) fn session_at(&self, key: ServerKey) -> Option<LspSession> {
        let token = Arc::downgrade(self.sessions.get(&key)?);
        Some(LspSession { language: key.0, slot: key.1, token })
    }

    pub(super) fn document_session(&self, path: &Path, lang: LanguageId) -> Option<LspSession> {
        self.session_at(self.routes.key(path, lang)?)
    }

    pub(super) fn client_for(&self, path: &Path, lang: LanguageId) -> Option<Arc<LspClient>> {
        self.clients.get(&self.routes.key(path, lang)?).cloned()
    }

    pub(crate) fn owns(&self, session: &LspSession, path: &Path) -> bool {
        self.routes.key(path, session.language) == Some(session.key())
    }

    pub(super) fn launch_folders(&self, key: ServerKey) -> Option<(String, NamedFolders)> {
        if self.routes.split.contains(&key.0) {
            let folder = self.folders.get(key.1)?.clone();
            return Some((folder.0.clone(), vec![folder]));
        }
        Some((vsr_lsp::path_to_file_uri(self.root_path.as_deref()?), self.folders.clone()))
    }

    pub(super) fn ensure_secondary(&mut self, path: &Path, lang: LanguageId) {
        let Some(key) = self.routes.key(path, lang) else { return };
        if key.1 == 0 || self.sessions.contains_key(&key) {
            return;
        }
        if self.root_path.as_deref().and_then(|root| self.container_language(root)) == Some(lang) {
            return;
        }
        // Never send excess files to the wrong root to stay within the cap.
        if self.sessions.keys().filter(|k| k.0 == lang && k.1 != 0).count()
            >= MAX_PROCESSES_PER_LANGUAGE - 1
        {
            self.routes.secondary.insert(key,LspServerState::Failed{
                error: format!("At most {MAX_PROCESSES_PER_LANGUAGE} language servers of this type can run in one workspace.")
            });
            return;
        }
        self.launch_at(key, None);
    }

    pub(crate) fn ensure_for(&mut self, path: &Path, lang: LanguageId) {
        if !self.in_workspace(path) {
            return;
        }
        match self.routes.key(path, lang) {
            Some((_, 0)) => self.ensure_started(lang),
            Some(_) => self.ensure_secondary(path, lang),
            None => {}
        }
    }

    /// Do not send any buffer until the initialized server has a known route.
    /// The capabilities of a later secondary must not rejoin a split session.
    pub(crate) fn register_client(&mut self, session: &LspSession, client: Arc<LspClient>) {
        let lang = session.language;
        self.clients.insert(session.key(), Arc::clone(&client));
        if session.slot == 0
            && self.folders.len() > 1
            && !client.supports_workspace_folders()
            && self.routes.split.insert(lang)
        {
            // Start at most once per folder, in workspace order. The order of
            // open tabs and randomized map iteration must not change the cap.
            let waiting: std::collections::BTreeMap<_, _> = self
                .documents
                .iter()
                .filter(|(_, language)| **language == lang)
                .filter_map(|(path, _)| {
                    self.routes.key(path, lang).map(|key| (key.1, path.clone()))
                })
                .collect();
            for (_, path) in waiting {
                self.ensure_secondary(&path, lang);
            }
        }
    }
}

impl VsrAppState {
    pub(crate) fn server_for_document(&self, doc: &EditorDocument) -> Option<&LspServerState> {
        if let Some(path) = &doc.path {
            let key = self.lsp_host.routes.key(path, doc.language)?;
            if key.1 != 0 {
                return self.lsp_host.routes.secondary.get(&key);
            }
        }
        self.lsp_states.get(&doc.language)
    }

    pub(crate) fn set_lsp_state(&mut self, session: &LspSession, state: LspServerState) {
        if session.slot == 0 {
            self.lsp_states.insert(session.language, state);
        } else {
            self.lsp_host.routes.secondary.insert(session.key(), state);
        }
    }

    pub(crate) fn lsp_session_failed(&mut self, session: &LspSession) {
        let key = session.key();
        self.lsp_host.semantic.remove_session(session);
        self.lsp_host.sessions.remove(&key);
        self.pending_lsp_requests.retain(|_, request| {
            !self.lsp_host.tracks(&request.path, session.language)
                || !self.lsp_host.owns(session, &request.path)
        });
        if let Some(client) = self.lsp_host.clients.remove(&key) {
            self.lsp_host.stop_client(client);
        }
        self.clear_server_diagnostics(Some((key.0, Some(key.1))));
    }

    pub(crate) fn remember_diagnostics(&mut self, session: &LspSession, path: &Path) {
        self.lsp_host.diagnostic_owners.insert(path.to_owned(), session.key());
    }
}
