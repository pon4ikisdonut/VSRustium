//! Stable version chooser. The read-only phase ends before the ordinary
//! single-package installation dialog, never with an implicit update.
use super::{
    registry::versions::{Checked, Page, Release, SIZE},
    registry_revision, Browser, Candidate, Outcome, Source,
};
use crate::{install, VsrAppState};
use anyhow::{ensure, Result};
use egui::{Context, Ui};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Weak,
};
use vsr_core::AppPaths;
use vsr_lsp::{ExtensionSource, InstalledExtension};

const CHANGED: &str = "The extension or workspace changed. Check versions again.";

#[derive(Clone)]
pub(super) struct Picker {
    id: String,
    pub paths: AppPaths,
    session: Weak<()>,
    revision: u64,
    installed: Option<Arc<InstalledExtension>>,
    page: Option<Arc<Page>>,
    selected: Option<Release>,
    cancelled: Arc<AtomicBool>,
    pub applying: bool,
}

fn local<'a>(state: &'a VsrAppState, id: &str) -> Result<Option<&'a InstalledExtension>> {
    let mut entries = state
        .extensions
        .extensions()
        .iter()
        .filter(|e| e.source == ExtensionSource::VsRustium && e.id.eq_ignore_ascii_case(id));
    let ext = entries.next();
    ensure!(
        entries.next().is_none() && ext.is_none_or(|e| install::managed(&state.paths.data_dir, e)),
        "Only one managed VSRustium installation can be updated."
    );
    Ok(ext)
}

impl Picker {
    fn new(state: &VsrAppState, ctx: &Context, id: String) -> Result<Self> {
        ensure!(install::valid_id(&id), "Invalid extension ID");
        let installed = local(state, &id)?.cloned().map(Arc::new);
        Ok(Self {
            id,
            installed,
            paths: state.paths.clone(),
            session: state.git.session(),
            revision: registry_revision(ctx),
            page: None,
            selected: None,
            cancelled: Arc::default(),
            applying: false,
        })
    }

    fn current(&self, state: &VsrAppState, ctx: &Context) -> bool {
        self.paths == state.paths
            && state.git.valid(&self.session)
            && self.revision == registry_revision(ctx)
            && local(state, &self.id).is_ok_and(|ext| ext == self.installed.as_deref())
    }

    fn available(&self, release: &Release) -> bool {
        self.id.eq_ignore_ascii_case(&release.id)
            && self.installed.as_ref().is_none_or(|ext| {
                install::newer(&release.version.to_string(), &ext.manifest.version)
            })
    }
}

pub(super) fn button(ui: &mut Ui, id: &str) -> bool {
    ui.button("Versions…")
        .on_hover_text(format!("Check stable versions of {id} on open-vsx.org"))
        .clicked()
}

impl Browser {
    pub(super) fn load_versions(&mut self, state: &VsrAppState, ctx: &Context, id: String) {
        if self.task.is_some() || self.discard_stale(state, ctx) {
            return;
        }
        match Picker::new(state, ctx, id) {
            Ok(picker) => {
                self.versions = Some(picker);
                self.load_page(0);
            }
            Err(error) => self.error(error.to_string()),
        }
    }

    fn load_page(&mut self, offset: usize) {
        let Some(picker) = &mut self.versions else { return };
        picker.selected = None;
        let id = picker.id.clone();
        let link = self.dependency.clone();
        self.start("Checking stable versions…", move || {
            if let Some(link) = &link {
                link.verify()?;
            }
            let page = Page::load(&id, offset)?;
            if let Some(link) = link {
                link.verify()?;
            }
            Ok(Outcome::Versions(page))
        });
    }

    pub(super) fn version_page(&mut self, page: Page) {
        if let Some(picker) = &mut self.versions {
            picker.page = Some(Arc::new(page));
            self.message.clear();
        }
    }

    pub(super) fn version_review(&mut self, state: &VsrAppState, checked: Checked) {
        let Some(picker) = &mut self.versions else { return };
        if picker.selected.take().as_ref() != Some(&checked.release)
            || !picker.available(&checked.release)
        {
            self.error(CHANGED);
            return;
        }
        self.review(
            state,
            Candidate {
                id: checked.release.id.clone(),
                version: checked.release.version.to_string(),
                source: Source::Version(Arc::new(checked)),
                references: None,
            },
        );
    }

    pub(super) fn discard_versions(&mut self, state: &VsrAppState, ctx: &Context) -> bool {
        let Some(picker) = &self.versions else { return false };
        if picker.applying {
            return false;
        }
        if picker.cancelled.load(Ordering::Acquire) {
            self.versions = None;
            self.message = "Version lookup cancelled.".into();
            return true;
        }
        if !picker.current(state, ctx)
            || self.dependency.as_ref().is_some_and(|link| !link.current(state, ctx))
        {
            self.versions = None;
            self.review = None;
            self.clear_dependency();
            self.entries.clear();
            self.error(CHANGED);
            return true;
        }
        false
    }

    pub(super) fn cancel_versions(&mut self) {
        let Some(picker) = &self.versions else { return };
        if !picker.applying {
            picker.cancelled.store(true, Ordering::Release);
            if self.task.is_none() {
                self.versions = None;
            }
        }
    }

    pub(super) fn show_versions(&mut self, state: &VsrAppState, ui: &mut Ui) {
        let Some(picker) = &self.versions else { return };
        ui.heading("Stable Versions");
        ui.strong(&picker.id);
        if ui.button("Back to Search").clicked() {
            self.versions = None;
            self.message.clear();
            return;
        }
        let Some(page) = &picker.page else {
            if ui.button("Retry").clicked() {
                self.load_page(0);
            }
            return;
        };
        let verb = if let Some(ext) = &picker.installed {
            ui.label(format!("Installed {} · newer versions only", ext.manifest.version));
            "Update…"
        } else {
            "Install…"
        };
        let mut navigate = None;
        ui.horizontal_wrapped(|ui| {
            let end = (page.offset + SIZE).min(page.total);
            if page.offset > 0 && ui.button("Previous").clicked() {
                navigate = Some(page.offset - SIZE);
            }
            ui.weak(format!(
                "Registry entries {}–{end} of {}",
                (page.offset + 1).min(end),
                page.total
            ));
            if end < page.total && ui.button("Next").clicked() {
                navigate = Some(end);
            }
            if ui.button("Refresh").on_hover_text("Reload this page from Open VSX").clicked() {
                navigate = Some(page.offset);
            }
        });
        let mut selected = None;
        let mut empty = true;
        egui::ScrollArea::vertical().id_salt(("versions", &picker.id, page.offset))
            .max_height((ui.ctx().screen_rect().height()-305.).max(60.)).show(ui, |ui| {
                for release in page.releases.iter().filter(|release| picker.available(release)) {
                    empty = false;
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(release.version.to_string());
                        ui.label(&release.platform);
                        if ui.button(verb).on_hover_text("Check this version on open-vsx.org before review").clicked() {
                            selected = Some(release.clone());
                        }
                    });
                }
                if empty {
                    ui.label("No eligible stable versions with a checksum for this platform on this page.");
                }
            });
        if self.task.is_some() || self.discard_versions(state, ui.ctx()) {
            return;
        }
        if let Some(offset) = navigate {
            self.load_page(offset);
        } else if let Some(release) = selected {
            let Some(picker) = &mut self.versions else { return };
            picker.selected = Some(release.clone());
            let cancelled = picker.cancelled.clone();
            let link = self.dependency.clone();
            self.start("Checking version and SHA-256…", move || {
                if let Some(link) = &link {
                    link.verify()?;
                }
                let checked = release.check(&cancelled)?;
                if let Some(link) = link {
                    link.verify()?;
                }
                Ok(Outcome::Checked(checked))
            });
        }
    }
}

#[cfg(test)]
mod tests;
