//! Only an explicit UI confirmation calls launch with a container transport.
//! Normal editor actions may use an existing session but cannot create a new one.

use super::{
    default_server_for_language, find_in_path, LanguageId, LspHost, LspServerState, Path,
    VsrAppState,
};
use crate::containers::language::Launch;
use vsr_core::NotificationLevel;

impl LspHost {
    pub(crate) fn container_language(&self, root: &Path) -> Option<LanguageId> {
        self.container_languages.get(root).copied()
    }
}

impl VsrAppState {
    pub(crate) fn start_container_language(&mut self, plan: Launch) -> Result<(), String> {
        plan.verify_current(self)?;
        let root = self.workspace_root.clone().ok_or("Open a local folder first.")?;
        let lang = plan.language();
        if self.lsp_host.root_path.as_ref() != Some(&root)
            || self.lsp_host.container_language(&root).is_some_and(|old| old != lang)
        {
            return Err("The language server route changed. Review the active folder again.".into());
        }
        self.lsp_server_failed(lang);
        self.clear_lsp_interactions();
        self.lsp_host.container_languages.insert(root, lang);
        self.lsp_states.insert(lang, LspServerState::Starting);
        self.lsp_host.launch(lang, Some(plan));
        Ok(())
    }

    /// Invalidate pending Docker checks as well as the current stdio session.
    /// Keep local auto-start blocked for this root until explicitly requested.
    pub(crate) fn stop_container_language(&mut self) {
        let Some(root) = self.lsp_host.root_path.as_deref() else { return };
        let Some(lang) = self.lsp_host.container_language(root) else { return };
        self.lsp_server_failed(lang);
        self.clear_lsp_interactions();
        self.lsp_states.insert(lang, LspServerState::Stopped);
    }

    pub(crate) fn use_host_language(&mut self, root: &Path) {
        let Some(lang) = self.lsp_host.container_language(root) else { return };
        if self.lsp_host.root_path.as_deref() == Some(root) {
            self.stop_container_language();
        }
        self.lsp_host.container_languages.remove(root);
        let Some(spec) = default_server_for_language(lang) else { return };
        if find_in_path(spec.command).is_none() {
            let reason = format!("{} is not installed on the host PATH.", spec.command);
            self.lsp_states.insert(lang, LspServerState::Unavailable { reason: reason.clone() });
            self.toast(NotificationLevel::Warning, reason);
            return;
        }
        self.lsp_host.ensure_started(lang);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn container_preference_blocks_host_autostart_only_in_its_own_project() {
        let runtime = Arc::new(tokio::runtime::Runtime::new().unwrap());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut host = LspHost::new(runtime, tx);
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("first");
        let other = temp.path().join("other");
        let lang = LanguageId::Rust;
        host.set_workspace_root(root.clone());
        host.container_languages.insert(root.clone(), lang);
        host.ensure_started(lang);
        assert!(host.session(lang).is_none());
        host.set_workspace_root(other.clone());
        assert!(host.container_language(&other).is_none());
        host.set_workspace_root(root.clone());
        assert_eq!(host.container_language(&root), Some(lang));
        host.ensure_started(lang);
        assert!(host.session(lang).is_none());
    }
}
