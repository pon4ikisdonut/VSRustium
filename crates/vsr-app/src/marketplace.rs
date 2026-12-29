//! Open VSX and local package management. Code activation is always a separate action.
pub(crate) mod dependency;
mod registry;
mod versions;

use crate::{
    install::{
        self,
        dependencies::Declarations,
        workspace::{disabled_label, Scope},
    },
    state::Overlay,
    VsrAppState,
};
use anyhow::{ensure, Result};
use registry::{search, Item};
use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
};
use vsr_core::NotificationLevel;
use vsr_lsp::{ExtensionManifest, ExtensionRegistry, ExtensionSource, InstalledExtension};

#[derive(Clone)]
enum Source {
    Registry(Item),
    Version(Arc<registry::versions::Checked>),
    Folder(PathBuf, Arc<install::FolderIdentity>),
    Archive(PathBuf, Arc<Vec<u8>>),
}

#[derive(Clone)]
struct Candidate {
    id: String,
    version: String,
    source: Source,
    references: Option<Arc<Declarations>>,
}

impl Candidate {
    fn local(manifest: ExtensionManifest, source: Source) -> Result<Self> {
        let references = Some(Arc::new(Declarations::read(&manifest)?));
        Ok(Self { id: manifest.id(), version: manifest.version, source, references })
    }

    fn review(self, data: &Path, registry: &ExtensionRegistry) -> Result<Review> {
        let local = registry.local(&self.id);
        if let Some(current) = local {
            ensure!(install::managed(data, current), "This extension is managed outside VSRustium");
            ensure!(
                install::newer(&self.version, &current.manifest.version),
                "{} {} is installed. Choose a newer version.",
                current.id,
                current.manifest.version
            );
        }
        Ok(Review::Install(self, local.cloned().map(Box::new)))
    }

    fn install(self, data: &Path, current: Option<&InstalledExtension>) -> Result<install::Change> {
        let expected = Some((self.id.as_str(), self.version.as_str()));
        match self.source {
            Source::Folder(path, identity) => {
                install::install_reviewed_folder(&identity, &path, data, expected, current)
            }
            Source::Archive(_, bytes) => install::install_vsix(&bytes, data, expected, current),
            Source::Registry(item) => {
                install::install_vsix(&item.download()?, data, expected, current)
            }
            Source::Version(checked) => {
                install::install_vsix(&checked.download()?, data, expected, current)
            }
        }
    }
}

#[derive(Clone)]
enum Review {
    Install(Candidate, Option<Box<InstalledExtension>>),
    Uninstall(Box<InstalledExtension>),
}

impl Review {
    fn apply(self, data: &Path) -> Result<install::Change> {
        match self {
            Self::Install(candidate, old) => candidate.install(data, old.as_deref()),
            Self::Uninstall(current) => install::uninstall(data, &current),
        }
    }

    fn describe(&self, ui: &mut egui::Ui, registry: &ExtensionRegistry) -> &'static str {
        match self {
            Self::Install(candidate, current) => {
                let verb = if current.is_some() { "Update" } else { "Install" };
                ui.heading(format!("{verb} {}?", candidate.id));
                if let Some(old) = current {
                    ui.label(format!("{} → {}", old.manifest.version, candidate.version));
                    ui.label("The new package replaces the installed folder, including any local changes.");
                    if let Some(status) = disabled_label(registry, old) {
                        ui.weak(format!("After update · {status}"));
                    }
                } else {
                    ui.label(format!("Version {}", candidate.version));
                }
                match &candidate.source {
                    Source::Registry(_) | Source::Version(_) => {
                        ui.label("Open VSX · SHA-256 checked before extraction");
                        if let Source::Version(checked) = &candidate.source {
                            ui.label(format!("Stable · {}", checked.release.platform));
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&checked.digest).monospace().small(),
                                )
                                .wrap(),
                            );
                        }
                        ui.weak("Only this package will be installed. Check its dependencies in Extensions after installation.");
                    }
                    Source::Archive(path, _) | Source::Folder(path, _) => {
                        ui.label(path.display().to_string());
                    }
                }
                if let Some(links) = &candidate.references {
                    if !links.required.is_empty() || !links.pack.is_empty() {
                        ui.weak("Review these separately in Extensions. No other packages will be installed.");
                        egui::ScrollArea::vertical().max_height(96.).show(ui, |ui| {
                            for (title, ids) in [
                                ("Required dependencies", &links.required),
                                ("Extension pack", &links.pack),
                            ] {
                                if !ids.is_empty() {
                                    ui.strong(format!("{title} ({})", ids.len()));
                                    for id in ids {
                                        ui.label(id);
                                    }
                                }
                            }
                        });
                    }
                }
                ui.weak("Only install packages you trust. Publisher signatures are not verified. Extension code requires a separate approval to run.");
                verb
            }
            Self::Uninstall(current) => {
                ui.heading(format!("Uninstall {} {}?", current.id, current.manifest.version));
                ui.label("This removes the installed folder and any local changes inside it.");
                ui.weak("This also clears this package's workspace exclusions in this profile.");
                ui.label(current.path.display().to_string());
                "Uninstall"
            }
        }
    }

    fn show(&self, ui: &mut egui::Ui, registry: &ExtensionRegistry) -> bool {
        let verb =
            if let Self::Install(Candidate { source: Source::Version(checked), .. }, _) = self {
                egui::ScrollArea::vertical()
                    .id_salt(("review-version", &checked.digest))
                    .max_height((ui.ctx().screen_rect().height() - 150.).max(80.))
                    .show(ui, |ui| self.describe(ui, registry))
                    .inner
            } else {
                self.describe(ui, registry)
            };
        ui.add_space(8.);
        ui.button(verb).clicked()
    }
}

enum Outcome {
    Found(Vec<Item>),
    Versions(registry::versions::Page),
    Checked(registry::versions::Checked),
    Local(Candidate),
    Changed(Box<install::Change>),
    Workspace { scope: Scope, id: String, message: String },
}
type Task = Arc<Mutex<mpsc::Receiver<Result<Outcome>>>>;

#[derive(Clone, Default)]
struct Browser {
    query: String,
    entries: Vec<Item>,
    dependency: Option<Arc<dependency::Link>>,
    versions: Option<versions::Picker>,
    task: Option<Task>,
    review: Option<Review>,
    message: String,
    level: Option<NotificationLevel>,
}

fn id() -> egui::Id {
    egui::Id::new("open-vsx")
}

pub(crate) fn registry_revision(ctx: &egui::Context) -> u64 {
    ctx.data(|d| d.get_temp(id().with("registry_revision")).unwrap_or_default())
}

fn contributes_active_theme(state: &VsrAppState, id: &str) -> bool {
    state.extensions.local(id).is_some_and(|ext| {
        state.extensions.is_enabled(ext)
            && ext.manifest.contributes.themes.iter().any(|t| t.label == state.theme.name)
    })
}

fn registry_changed(state: &mut VsrAppState, ctx: &egui::Context, active_theme: bool) {
    state.reload_extension_scope();
    let revision = registry_revision(ctx).wrapping_add(1);
    ctx.data_mut(|d| d.insert_temp(id().with("registry_revision"), revision));
    if active_theme {
        state.refresh_extension_theme();
    }
}

impl Browser {
    fn take(state: &VsrAppState, ctx: &egui::Context) -> Self {
        ctx.data_mut(|d| d.remove_temp::<Self>(id()))
            .unwrap_or_else(|| Self { query: state.extensions_query.clone(), ..Self::default() })
    }

    fn store(self, ctx: &egui::Context) {
        ctx.data_mut(|d| {
            d.insert_temp(id().with("background"), self.task.is_some());
            d.insert_temp(id(), self);
        });
    }

    fn start(&mut self, label: &str, work: impl FnOnce() -> Result<Outcome> + Send + 'static) {
        let (sender, receiver) = mpsc::channel();
        self.task = Some(Arc::new(Mutex::new(receiver)));
        self.message = label.into();
        self.level = None;
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
    }

    fn change(&mut self, work: impl FnOnce() -> Result<install::Change> + Send + 'static) {
        self.start("Applying extension changes…", move || {
            work().map(Box::new).map(Outcome::Changed)
        });
    }

    fn search(&mut self) {
        self.clear_dependency();
        let query = self.query.trim().to_owned();
        self.entries.clear();
        self.start("Checking Open VSX…", move || search(&query).map(Outcome::Found));
    }

    fn lookup(&mut self, id: &str) {
        self.query = format!("@id:{id}");
        self.search();
    }

    fn error(&mut self, message: impl Into<String>) {
        self.message = message.into();
        self.level = Some(NotificationLevel::Error);
    }

    fn review(&mut self, state: &VsrAppState, candidate: Candidate) {
        match candidate.review(&state.paths.data_dir, &state.extensions) {
            Ok(review) => {
                self.review = Some(review);
                self.message = "Open Browse Marketplace to review this extension.".into();
                self.level = None;
            }
            Err(err) => self.error(err.to_string()),
        }
    }

    fn finish(&mut self, state: &mut VsrAppState, ctx: &egui::Context, change: install::Change) {
        let install::Change { id, package, message, cleanup_warning } = change;
        let active_theme = contributes_active_theme(state, &id);
        let link = self.dependency.take();
        let versions = self.versions.take();
        if versions.is_some() {
            self.entries.clear();
        }
        if versions.is_some_and(|v| v.paths != state.paths)
            || link.as_ref().is_some_and(|link| state.paths != link.paths)
        {
            self.query.clear();
            self.entries.clear();
            self.error("Installation completed in the previous profile.");
            return;
        }
        let stale = link.as_ref().is_some_and(|link| !link.current(state, ctx));
        if link.is_some() {
            self.entries.clear();
        }
        if let Some(ext) = package.as_ref().filter(|_| !stale) {
            ctx.data_mut(|d| {
                d.insert_temp(
                    egui::Id::new("selected_extension_source"),
                    ExtensionSource::VsRustium,
                )
            });
            state.extensions_selected_id = Some(ext.id.clone());
            if let Some(link) = link {
                link.remember(ctx);
                state.extensions_query = format!("@id:{}", ext.id);
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("jump_to_extension"), true));
            } else {
                state.extensions_query.clear();
            }
        } else if package.is_none()
            && state.extensions_selected_id.as_ref().is_some_and(|s| s.eq_ignore_ascii_case(&id))
        {
            state.extensions_selected_id = None;
        }
        state.extensions.update_local(&id, package);
        registry_changed(state, ctx, active_theme);
        self.message = message;
        if state.extensions.local(&id).is_some_and(|ext| state.extensions.workspace_disabled(ext)) {
            self.message.push_str(". Disabled in this workspace.");
        }
        if let Some(path) = cleanup_warning {
            self.level = Some(NotificationLevel::Warning);
            self.message.push_str(&format!(". Could not remove the backup at {}", path.display()));
        }
    }

    fn poll(&mut self, state: &mut VsrAppState, ctx: &egui::Context) {
        let Some(task) = &self.task else { return };
        let result = task.lock().unwrap_or_else(|e| e.into_inner()).try_recv();
        if !matches!(&result, Err(mpsc::TryRecvError::Empty)) && self.discard_versions(state, ctx) {
            self.task = None;
            return;
        }
        match result {
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Err(_) => {
                self.versions = None;
                self.clear_dependency();
                self.error("Operation interrupted");
            }
            Ok(Err(err)) => {
                if self.versions.as_ref().is_some_and(|v| v.applying) {
                    self.versions = None;
                }
                self.clear_dependency();
                self.error(format!("{err:#}"));
            }
            Ok(Ok(Outcome::Found(entries))) => {
                if !self.discard_stale(state, ctx) {
                    self.message = format!("{} results", entries.len());
                    self.entries = entries;
                }
            }
            Ok(Ok(Outcome::Versions(page))) => self.version_page(page),
            Ok(Ok(Outcome::Checked(checked))) => self.version_review(state, checked),
            Ok(Ok(Outcome::Local(candidate))) => self.review(state, candidate),
            Ok(Ok(Outcome::Changed(change))) => self.finish(state, ctx, *change),
            Ok(Ok(Outcome::Workspace { scope, id, message })) => {
                if Scope::capture(state).as_ref() == Ok(&scope) {
                    let active_theme = contributes_active_theme(state, &id);
                    registry_changed(state, ctx, active_theme);
                    self.message = message;
                } else {
                    self.message = format!("Updated {id} in the previous workspace.");
                }
            }
        }
        self.task = None;
    }
}

pub(crate) fn busy(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(id().with("background")).unwrap_or_default())
}

pub(crate) fn poll_background(state: &mut VsrAppState, ctx: &egui::Context) {
    if !busy(ctx) {
        return;
    }
    let mut browser = Browser::take(state, ctx);
    browser.poll(state, ctx);
    if browser.task.is_none() && !matches!(state.overlay, Overlay::Marketplace) {
        state.toast(browser.level.unwrap_or(NotificationLevel::Info), browser.message.clone());
    }
    browser.store(ctx);
}

pub(crate) enum Action {
    Toggle,
    ToggleWorkspace,
    Check,
    Uninstall,
}

fn available(state: &mut VsrAppState, ctx: &egui::Context) -> Option<Browser> {
    let mut browser = Browser::take(state, ctx);
    if browser.task.is_some() || browser.review.is_some() {
        browser.store(ctx);
        crate::actions::open_overlay(state, Overlay::Marketplace);
        state.toast(NotificationLevel::Warning, "Finish the current extension operation first.");
        return None;
    }
    browser.clear_dependency();
    browser.versions = None;
    Some(browser)
}

/// The sidebar only performs an exact registry lookup after a user action.
/// Search results still require a separate package review and confirmation.
pub(crate) fn lookup(state: &mut VsrAppState, ctx: &egui::Context, id: &str) {
    let Some(mut browser) = available(state, ctx) else { return };
    browser.lookup(id);
    browser.store(ctx);
    crate::actions::open_overlay(state, Overlay::Marketplace);
    ctx.request_repaint();
}

pub(crate) fn manage(
    state: &mut VsrAppState,
    ctx: &egui::Context,
    ext: InstalledExtension,
    action: Action,
) {
    let Some(mut browser) = available(state, ctx) else { return };
    match action {
        Action::Toggle => {
            if ext.enabled && install::managed(&state.paths.data_dir, &ext) {
                crate::host::before_disable(state, &ext.id);
            }
            let data = state.paths.data_dir.clone();
            browser.change(move || install::toggle(&data, ext));
        }
        Action::ToggleWorkspace => {
            let data = state.paths.data_dir.clone();
            let target = Scope::capture(state).and_then(|scope| {
                if !install::managed(&data, &ext) {
                    Err("Only installed VSRustium packages can be changed")
                } else if state.extension_scope_error.is_some() {
                    Err("Cannot read workspace extension settings. Refresh Extensions and try again.")
                } else {
                    Ok(scope)
                }
            });
            match target {
                Err(reason) => state.toast(NotificationLevel::Warning, reason),
                Ok(scope) => {
                    let was_disabled = state.extensions.workspace_disabled(&ext);
                    if !was_disabled {
                        crate::host::before_disable(state, &ext.id);
                    }
                    browser.start("Changing workspace enablement…", move || {
                        let message = scope.toggle(&data, &ext, was_disabled)?;
                        Ok(Outcome::Workspace { scope, id: ext.id, message })
                    });
                }
            }
        }
        Action::Check => {
            browser.lookup(&ext.id);
            crate::actions::open_overlay(state, Overlay::Marketplace);
        }
        Action::Uninstall => {
            browser.review = Some(Review::Uninstall(Box::new(ext)));
            crate::actions::open_overlay(state, Overlay::Marketplace);
        }
    }
    browser.store(ctx);
    ctx.request_repaint();
}

pub(crate) fn review_folder(state: &mut VsrAppState, ctx: &egui::Context, folder: PathBuf) {
    let Some(mut browser) = available(state, ctx) else { return };
    browser.start("Reading extension folder…", move || {
        let (manifest, identity) = install::read_folder(&folder)?;
        Candidate::local(manifest, Source::Folder(folder, Arc::new(identity))).map(Outcome::Local)
    });
    browser.store(ctx);
    crate::actions::open_overlay(state, Overlay::Marketplace);
}

fn result_row(ui: &mut egui::Ui, state: &VsrAppState, item: &Item) -> bool {
    ui.horizontal_wrapped(|ui| {
        ui.strong(&item.id);
        ui.weak(&item.version);
        let verb = if let Some(current) = state.extensions.local(&item.id) {
            let status = disabled_label(&state.extensions, current).unwrap_or("Installed");
            ui.label(format!("{status} {}", current.manifest.version));
            if !install::managed(&state.paths.data_dir, current)
                || !install::newer(&item.version, &current.manifest.version)
            {
                return false;
            }
            "Update…"
        } else {
            "Install…"
        };
        if !item.has_checksum() {
            ui.weak("SHA-256 unavailable");
            return false;
        }
        ui.button(verb).clicked()
    })
    .inner
}

fn browse(ui: &mut egui::Ui, state: &VsrAppState, browser: &mut Browser) {
    if browser.versions.is_some() {
        browser.show_versions(state, ui);
        return;
    }
    ui.heading("Extensions · Open VSX");
    ui.weak("Search sends your query to open-vsx.org. Installation never starts extension code.");
    ui.horizontal_wrapped(|ui| {
        let field = ui.add(
            egui::TextEdit::singleline(&mut browser.query)
                .hint_text("Search Open VSX or @id:publisher.name")
                .desired_width((ui.available_width() - 208.).max(150.))
                .char_limit(206),
        );
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if field.changed() {
            browser.clear_dependency();
            browser.entries.clear();
        }
        if ui.button("Search").clicked() || entered {
            browser.search();
        } else if ui.button("Install from VSIX…").clicked() {
            if let Some(path) =
                rfd::FileDialog::new().add_filter("VSIX package", &["vsix"]).pick_file()
            {
                browser.clear_dependency();
                browser.start("Reading VSIX manifest…", move || {
                    let (manifest, bytes) = install::read_vsix(&path)?;
                    Candidate::local(manifest, Source::Archive(path, Arc::new(bytes)))
                        .map(Outcome::Local)
                });
            }
        }
    });
    if let Some(exact) = browser.query.trim().strip_prefix("@id:").map(str::trim) {
        if install::valid_id(exact) && versions::button(ui, exact) {
            browser.load_versions(state, ui.ctx(), exact.to_owned());
            return;
        }
    }
    let mut selected = None;
    let mut versions = None;
    egui::ScrollArea::vertical()
        .max_height((ui.ctx().screen_rect().height() - 270.).max(70.))
        .show(ui, |ui| {
            for item in &browser.entries {
                ui.separator();
                if result_row(ui, state, item) {
                    selected = Some(item.clone());
                }
                if !browser.query.trim().starts_with("@id:") && versions::button(ui, &item.id) {
                    versions = Some(item.id.clone());
                }
                ui.label(&item.description);
            }
        });
    if let Some(id) = versions {
        browser.load_versions(state, ui.ctx(), id);
    } else if let Some(item) = selected.filter(|_| !browser.discard_stale(state, ui.ctx())) {
        browser.review(
            state,
            Candidate {
                id: item.id.clone(),
                version: item.version.clone(),
                source: Source::Registry(item),
                references: None,
            },
        );
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &egui::Context) {
    let mut browser = Browser::take(state, ctx);
    if browser.task.is_none() {
        browser.discard_versions(state, ctx);
    }
    if browser.task.is_none()
        && browser.dependency.as_ref().is_some_and(|link| !link.selected(state, ctx))
    {
        browser.discard_stale(state, ctx);
    }
    let dialog = egui::Modal::new(id()).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 72.).clamp(240., 680.));
        // A centered Area remembers the previous frame's content height.
        // Size scrollable results from the window after an asynchronous
        // lookup so the rows don't move under the pointer on every frame.
        ui.set_max_height((ctx.screen_rect().height() - 48.).max(100.));
        if let Some(review) = browser.review.take() {
            if review.show(ui, &state.extensions) {
                if browser.discard_versions(state, ctx) || browser.discard_stale(state, ctx) {
                    return false;
                }
                if let Some(v) = &mut browser.versions {
                    v.applying = true;
                }
                let data = state.paths.data_dir.clone();
                let link = browser.dependency.clone();
                browser.change(move || {
                    if let Some(link) = link {
                        link.verify()?;
                    }
                    review.apply(&data)
                });
            } else if ui.button("Cancel").clicked() {
                browser.message.clear();
                return browser.versions.is_none();
            } else {
                browser.review = Some(review);
            }
            return false;
        }
        ui.add_enabled_ui(browser.task.is_none(), |ui| browse(ui, state, &mut browser));
        if browser.task.is_some() {
            ui.spinner();
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if !browser.message.is_empty() {
            let color = match browser.level {
                Some(NotificationLevel::Error) => ui.visuals().error_fg_color,
                Some(NotificationLevel::Warning) => ui.visuals().warn_fg_color,
                _ => ui.visuals().text_color(),
            };
            ui.colored_label(color, &browser.message);
        }
        let reading = browser.versions.as_ref().is_some_and(|v| !v.applying);
        ui.button(if browser.task.is_none() {
            "Close"
        } else if reading {
            "Cancel"
        } else {
            "Continue in Background"
        })
        .clicked()
    });
    if dialog.inner || dialog.should_close() {
        browser.cancel_versions();
        if browser.review.take().is_some() || dialog.inner && browser.task.is_none() {
            browser.message.clear();
        }
        state.overlay = Overlay::None;
    }
    browser.store(ctx);
}
