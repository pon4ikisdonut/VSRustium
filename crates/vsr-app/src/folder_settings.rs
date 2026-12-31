//! Workspace-wide settings stay separate from the resource options of individual folders.
//! A folder is read on first use and after a settings change, never during editor painting.

use crate::state::{TabContent, VsrAppState};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use vsr_config::{
    parse_jsonc_value, AutoClosingBrackets, AutoSave, CursorBlinking, FileExclusion, LineNumbers,
    RenderWhitespace, Settings, SettingsPatch, WordWrap,
};
use vsr_core::NotificationLevel;
use vsr_editor::EditorDocument;
use vsr_workspace::{GlobFilter, SearchOptions};

pub(crate) fn exclusion_filter(
    map: &BTreeMap<String, FileExclusion>,
) -> vsr_workspace::Result<GlobFilter> {
    let mut enabled = Vec::new();
    let mut siblings = Vec::new();
    for (glob, rule) in map {
        match rule {
            FileExclusion::Enabled(true) => enabled.push(glob),
            FileExclusion::Enabled(false) => {}
            FileExclusion::Sibling { when } => siblings.push((glob.clone(), when.clone())),
        }
    }
    GlobFilter::from_patterns(&enabled, false)?.with_siblings(&siblings, false)
}

const FOLDER_FILE: &str = ".vscode/settings.json";
const MAX_FOLDER_BYTES: u64 = 1024 * 1024;
// Large folder lists and their JSONC comments survive Save Workspace As.
// The settings and all other top-level data still share the 1 MiB budget.
const MAX_PROJECT_BYTES: u64 = 4 * MAX_FOLDER_BYTES;
pub(crate) const SEMANTIC: &str = "editor.semanticHighlighting.enabled";
pub(crate) const INLAY_HINTS: &str = "editor.inlayHints.enabled";
pub(crate) const SCROLL_VERTICAL: &str = "editor.scrollbar.vertical";
pub(crate) const SCROLL_HORIZONTAL: &str = "editor.scrollbar.horizontal";
pub(crate) const MINIMAP_SLIDER: &str = "editor.minimap.showSlider";

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Scope {
    #[default]
    User,
    /// An ordinary single-folder project.
    Workspace,
    /// The "settings" member inside a .code-workspace document.
    SavedWorkspace,
    /// Resource-scoped keys only. Never let a folder switch themes or select a terminal.
    Folder,
}

impl Scope {
    pub(crate) fn supports(self, key: &str) -> bool {
        match self {
            Self::User => true,
            // Explicit allowlist: never let a repository or .code-workspace file
            // override terminal.integrated.shell, update.mode,
            // workbench.localHistory.enabled, or arbitrary unknown keys.
            Self::Workspace | Self::SavedWorkspace => {
                Self::Folder.supports(key)
                    || matches!(
                        key,
                        "workbench.colorTheme"
                            | "workbench.iconTheme"
                            | "editor.fontFamily"
                            | "files.autoSave"
                            | "files.autoSaveDelay"
                            | "files.hotExit"
                            | "files.defaultLanguage"
                            | "terminal.integrated.fontSize"
                            | "window.zoomLevel"
                    )
            }
            Self::Folder => matches!(
                key,
                "editor.fontSize"
                    | "editor.tabSize"
                    | "editor.insertSpaces"
                    | "editor.autoClosingBrackets"
                    | "editor.lineNumbers"
                    | "editor.wordWrap"
                    | "editor.minimap.enabled"
                    | "editor.stickyScroll.enabled"
                    | "editor.minimap.maxColumn"
                    | "editor.minimap.scale"
                    | MINIMAP_SLIDER
                    | SCROLL_VERTICAL
                    | SCROLL_HORIZONTAL
                    | "editor.renderWhitespace"
                    | "editor.cursorBlinking"
                    | "editor.bracketPairColorization.enabled"
                    | SEMANTIC
                    | INLAY_HINTS
                    | "editor.formatOnSave"
                    | "files.exclude"
                    | "files.trimTrailingWhitespace"
                    | "files.insertFinalNewline"
            ),
        }
    }

    fn patch(self, mut layer: Value) -> Result<SettingsPatch> {
        let map = layer.as_object_mut().context("Expected a JSON settings object")?;
        map.retain(|key, _| self.supports(key));
        Ok(serde_json::from_value(layer)?)
    }

    pub(crate) fn apply(self, base: &mut Settings, layer: Value) -> Result<()> {
        let mut patch = self.patch(layer)?;
        if let Some(local) = patch.files_exclude.take() {
            let mut map = base.files_exclude.clone();
            map.extend(local);
            exclusion_filter(&map)?;
            patch.files_exclude = Some(map);
        }
        base.apply_patch(patch)?;
        Ok(())
    }
}

pub(crate) fn apply_workspace(base: &mut Settings, path: &Path) -> Result<()> {
    let source = read_workspace(path)?;
    let mut workspace = parse_jsonc_value(&source)?;
    if let Some(layer) = workspace.get_mut("settings") {
        Scope::SavedWorkspace.apply(base, layer.take())?;
    }
    Ok(())
}

pub(crate) fn read_folder(path: &Path) -> Result<String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        match parent.symlink_metadata() {
            Ok(meta) => ensure!(
                vsr_workspace::snapshot::regular_metadata(&meta, true),
                "Expected a regular settings directory"
            ),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
            Err(e) => return Err(e.into()),
        }
    }
    match path.symlink_metadata() {
        Ok(meta) => read_settings_file(path, meta, MAX_FOLDER_BYTES),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn read_workspace(path: &Path) -> Result<String> {
    let text = read_settings_file(path, path.symlink_metadata()?, MAX_PROJECT_BYTES)?;
    validate_workspace_size(&text)?;
    Ok(text)
}

pub(crate) fn validate_workspace_size(text: &str) -> Result<()> {
    let bytes = text.len() as u64;
    ensure!(bytes <= MAX_PROJECT_BYTES, "Workspace file exceeds 4 MiB");
    if bytes > MAX_FOLDER_BYTES {
        let folders = crate::jsonc::member_range(text, "folders")?
            .filter(|range| text[range.clone()].starts_with('['))
            .map_or(0, |span| span.len() as u64);
        ensure!(bytes - folders <= MAX_FOLDER_BYTES, "Workspace settings exceed 1 MiB");
    }
    Ok(())
}

fn read_settings_file(path: &Path, meta: fs::Metadata, limit: u64) -> Result<String> {
    ensure!(
        vsr_workspace::snapshot::regular_metadata(&meta, false),
        "Expected a regular settings file"
    );
    ensure!(meta.len() <= limit, "Settings file exceeds {} MiB", limit / MAX_FOLDER_BYTES);
    let file = vsr_workspace::snapshot::open_regular_nofollow(path)?;
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= limit, "Settings file exceeds {} MiB", limit / MAX_FOLDER_BYTES);
    Ok(text)
}

pub(crate) fn validate_folder_size(text: &str) -> Result<()> {
    ensure!(text.len() as u64 <= MAX_FOLDER_BYTES, "Workspace settings exceed 1 MiB");
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Scrollbar {
    #[default]
    Auto,
    Visible,
    Hidden,
}

impl Scrollbar {
    fn parse(value: Option<&Value>) -> Option<Self> {
        match value?.as_str()? {
            "auto" => Some(Self::Auto),
            "visible" => Some(Self::Visible),
            "hidden" => Some(Self::Hidden),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Options {
    pub editor_font_size: f32,
    pub editor_tab_size: usize,
    pub editor_line_numbers: LineNumbers,
    pub editor_word_wrap: WordWrap,
    pub editor_minimap_enabled: bool,
    pub editor_sticky_scroll_enabled: bool,
    pub editor_minimap_max_column: usize,
    pub editor_minimap_scale: u8,
    pub minimap_slider_always: bool,
    pub vertical_scrollbar: Scrollbar,
    pub horizontal_scrollbar: Scrollbar,
    pub editor_render_whitespace: RenderWhitespace,
    pub editor_cursor_blinking: CursorBlinking,
    pub editor_bracket_pair_colorization_enabled: bool,
    pub semantic_highlighting: Option<bool>,
    pub inlay_hints: bool,
    insert_spaces: bool,
    close_brackets: bool,
    trim_trailing: bool,
    final_newline: bool,
}

fn inlay_setting(value: Option<&Value>, inherited: bool) -> bool {
    match value {
        Some(Value::Bool(enabled)) => *enabled,
        Some(Value::String(mode)) if mode == "on" => true,
        Some(Value::String(mode)) if mode == "off" => false,
        _ => inherited,
    }
}

fn semantic_setting(value: Option<&Value>, inherited: Option<bool>) -> Option<bool> {
    match value {
        Some(Value::Bool(enabled)) => Some(*enabled),
        Some(Value::String(mode)) if mode == "configuredByTheme" => None,
        _ => inherited,
    }
}

impl Options {
    pub(crate) fn resolve(base: &Settings, patch: Option<&SettingsPatch>) -> Self {
        let scrollbar = |key: &str| {
            Scrollbar::parse(patch.and_then(|p| p.extra.get(key)))
                .or_else(|| Scrollbar::parse(base.extra.get(key)))
                .unwrap_or_default()
        };
        let minimap_slider_always =
            [patch.and_then(|p| p.extra.get(MINIMAP_SLIDER)), base.extra.get(MINIMAP_SLIDER)]
                .into_iter()
                .flatten()
                .find_map(|value| match value.as_str()? {
                    "always" => Some(true),
                    "mouseover" => Some(false),
                    _ => None,
                })
                .unwrap_or(false);
        // Keep inheritance live when a command changes zoom, wrap or the minimap.
        // Select scalar fields directly without cloning all settings on each frame.
        macro_rules! field {
            ($key:ident) => {
                patch.and_then(|p| p.$key).unwrap_or(base.$key)
            };
        }
        Self {
            editor_font_size: field!(editor_font_size),
            editor_tab_size: field!(editor_tab_size),
            editor_line_numbers: field!(editor_line_numbers),
            editor_word_wrap: field!(editor_word_wrap),
            editor_minimap_enabled: field!(editor_minimap_enabled),
            editor_sticky_scroll_enabled: field!(editor_sticky_scroll_enabled),
            editor_minimap_max_column: field!(editor_minimap_max_column),
            editor_minimap_scale: field!(editor_minimap_scale),
            minimap_slider_always,
            vertical_scrollbar: scrollbar(SCROLL_VERTICAL),
            horizontal_scrollbar: scrollbar(SCROLL_HORIZONTAL),
            editor_render_whitespace: field!(editor_render_whitespace),
            editor_cursor_blinking: field!(editor_cursor_blinking),
            editor_bracket_pair_colorization_enabled: field!(
                editor_bracket_pair_colorization_enabled
            ),
            semantic_highlighting: semantic_setting(
                patch.and_then(|p| p.extra.get(SEMANTIC)),
                semantic_setting(base.extra.get(SEMANTIC), None),
            ),
            inlay_hints: inlay_setting(
                patch.and_then(|p| p.extra.get(INLAY_HINTS)),
                inlay_setting(base.extra.get(INLAY_HINTS), true),
            ),
            insert_spaces: field!(editor_insert_spaces),
            close_brackets: field!(editor_auto_closing_brackets) != AutoClosingBrackets::Never,
            trim_trailing: field!(files_trim_trailing_whitespace) || field!(editor_format_on_save),
            final_newline: field!(files_insert_final_newline),
        }
    }
    pub fn apply(self, doc: &mut EditorDocument) {
        doc.tab_size = self.editor_tab_size;
        doc.insert_spaces = self.insert_spaces;
        doc.auto_closing_brackets = self.close_brackets;
    }

    pub fn save_rules(self) -> (bool, bool) {
        (self.trim_trailing, self.final_newline)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct AutoSaveOptions {
    pub mode: AutoSave,
    pub delay: Duration,
}

impl AutoSaveOptions {
    fn from_settings(settings: &Settings) -> Self {
        let mode = settings.files_auto_save;
        let delay = if mode == AutoSave::AfterDelay {
            let ms = settings.extra.get("files.autoSaveDelay").and_then(Value::as_u64);
            Duration::from_millis(ms.unwrap_or(1000))
        } else {
            Duration::ZERO
        };
        Self { mode, delay }
    }
}

// Documents outside the current roots keep the profile's write policy, even
// when the workspace still supplies window-wide presentation preferences.
#[derive(Clone, Copy)]
struct UserWrites {
    auto_save: AutoSaveOptions,
    rules: (bool, bool),
}

/// Shared by indexing, Quick Open, search and replace workers. Swapping the slot for
/// one directory invalidates it without sharing late replies with a fresh workspace.
#[derive(Clone, Default)]
pub(crate) struct Cache {
    roots: BTreeMap<PathBuf, Arc<OnceLock<Layer>>>,
    base: Arc<BTreeMap<String, FileExclusion>>,
    user_writes: Option<UserWrites>,
}

#[derive(Default)]
struct Layer {
    patch: SettingsPatch,
    filter: Option<GlobFilter>,
    error: Option<String>,
    reported: AtomicBool,
    opened: AtomicBool,
}

impl Cache {
    fn load(&self, root: &Path) -> Result<Layer> {
        let text = read_folder(&root.join(FOLDER_FILE))?;
        let mut patch = Scope::Folder.patch(parse_jsonc_value(&text)?)?;
        patch.validate()?;
        let filter = if let Some(local) = patch.files_exclude.take() {
            let mut map = (*self.base).clone();
            map.extend(local);
            Some(exclusion_filter(&map)?)
        } else {
            None
        };
        Ok(Layer { patch, filter, ..Layer::default() })
    }

    fn read(&self, root: &Path) -> Layer {
        self.load(root)
            .unwrap_or_else(|error| Layer { error: Some(error.to_string()), ..Layer::default() })
    }

    /// A scan may have populated the slot before the watcher was ready. Read the
    /// current settings on the first actual open, then rely on watcher invalidation.
    fn open(&mut self, path: &Path) -> bool {
        let Some(root) = path.ancestors().find(|dir| self.roots.contains_key(*dir)) else {
            return false;
        };
        let layer = self.roots[root].get_or_init(|| {
            let layer = self.read(root);
            layer.opened.store(true, Ordering::Relaxed);
            layer
        });
        if layer.opened.swap(true, Ordering::Relaxed) {
            return false;
        }
        let current = self.read(root);
        let changed = layer.error != current.error
            || match (&current.filter, &layer.filter) {
                (Some(current), Some(old)) => !current.same_rules(old),
                (None, None) => false,
                _ => true,
            };
        current.opened.store(true, Ordering::Relaxed);
        self.roots.insert(root.to_owned(), Arc::new(OnceLock::from(current)));
        changed
    }

    /// Read only initialized slots when painting an existing tab.
    fn get(&self, path: &Path) -> Option<&SettingsPatch> {
        let slot = path.ancestors().find_map(|dir| self.roots.get(dir))?;
        slot.get().map(|layer| &layer.patch)
    }

    pub(crate) fn filters(&self, cancel: &AtomicBool) -> BTreeMap<PathBuf, GlobFilter> {
        let mut result = BTreeMap::new();
        for (root, slot) in &self.roots {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if let Some(filter) = &slot.get_or_init(|| self.read(root)).filter {
                result.insert(root.clone(), filter.clone());
            }
        }
        result
    }

    /// Run on the blocking pool, even when search raced the initial index.
    pub(crate) fn apply_filters(&self, options: &mut SearchOptions, extra: &[String]) {
        let Some(cancel) = options.cancel.as_deref() else { return };
        for (root, filter) in self.filters(cancel) {
            let mut patterns = filter.patterns().to_vec();
            patterns.extend_from_slice(extra);
            options
                .folder_sibling_exclude_globs
                .insert(root.clone(), filter.sibling_patterns().to_vec());
            options.folder_exclude_globs.insert(root, patterns);
        }
    }
}

impl VsrAppState {
    fn apply_workspace_layer(&self, settings: &mut Settings) -> Result<()> {
        if let Some(file) = &self.workspace_file {
            apply_workspace(settings, file)?;
        } else if self.folders.len() <= 1 {
            if let Some(root) = &self.workspace_root {
                let source = read_folder(&root.join(FOLDER_FILE))?;
                if !source.is_empty() {
                    Scope::Workspace.apply(settings, parse_jsonc_value(&source)?)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn reload_workspace_settings(&mut self) {
        let (mut settings, mut error) = match Settings::load_from_file(&self.paths.settings_path())
        {
            Ok(settings) => (settings, None),
            Err(err) => (Settings::default(), Some(err.into())),
        };
        self.folder_settings.user_writes = self.workspace_root.as_ref().map(|_| UserWrites {
            auto_save: AutoSaveOptions::from_settings(&settings),
            rules: Options::resolve(&settings, None).save_rules(),
        });
        // Scope::apply validates the complete patch before mutating the user layer.
        if error.is_none() {
            error = self.apply_workspace_layer(&mut settings).err();
        }
        if let Some(err) = error {
            self.toast(
                NotificationLevel::Warning,
                format!("Could not load workspace settings: {err}"),
            );
        }
        self.settings = settings;
        let theme = self.settings.workbench_color_theme.clone();
        self.set_theme(&theme);
        self.apply_settings_to_open_docs();
    }

    /// Membership is based on the canonical destination, never the active tab.
    /// A folder slot counts even when its settings have not been read yet.
    pub(crate) fn workspace_owns_file(&self, path: &Path) -> bool {
        self.workspace_root.as_ref().is_some_and(|root| path.starts_with(root))
            || (self.folders.len() > 1
                && path.ancestors().any(|dir| self.folder_settings.roots.contains_key(dir)))
    }

    pub(crate) fn auto_save_options(&self) -> (AutoSaveOptions, AutoSaveOptions) {
        let workspace = AutoSaveOptions::from_settings(&self.settings);
        let user = self.folder_settings.user_writes.map_or(workspace, |user| user.auto_save);
        (workspace, user)
    }

    pub(crate) fn resource_options(&mut self, path: &Path) -> Options {
        if let Some(user) = self.folder_settings.user_writes {
            if !self.workspace_owns_file(path) {
                let mut options = Options::resolve(&self.settings, None);
                (options.trim_trailing, options.final_newline) = user.rules;
                return options;
            }
        }
        if self.workspace_file.is_none() && self.folders.len() <= 1 {
            return Options::resolve(&self.settings, None);
        }
        if self.folder_settings.open(path) {
            self.refresh_folder_results();
        }
        Options::resolve(&self.settings, self.folder_settings.get(path))
    }

    fn refresh_folder_results(&mut self) {
        self.invalidate_folder_results();
        if let Some(root) = self.workspace_root.clone() {
            self.spawn_file_index(&root);
        }
    }

    pub(crate) fn update_folder_filters(&mut self, filters: BTreeMap<PathBuf, GlobFilter>) {
        if let Some(tree) = &mut self.file_tree {
            if let Err(error) = tree.set_folder_excludes(filters) {
                self.toast(NotificationLevel::Warning, format!("Explorer refresh: {error}"));
            }
        }
        let mut warnings = Vec::new();
        for (root, name) in &self.folders {
            if let Some(layer) = self.folder_settings.roots.get(root).and_then(|slot| slot.get()) {
                if let Some(error) = &layer.error {
                    if !layer.reported.swap(true, Ordering::Relaxed) {
                        warnings.push(format!("Folder settings ({name}): {error}"));
                    }
                }
            }
        }
        for warning in warnings {
            self.toast(NotificationLevel::Warning, warning);
        }
    }

    pub(crate) fn tab_options(&self, index: usize) -> Options {
        let Some(TabContent::Editor(doc)) = self.tabs.get(index).map(|t| &t.content) else {
            return Options::resolve(&self.settings, None);
        };
        let patch = doc.path.as_deref().and_then(|path| self.folder_settings.get(path));
        let mut result = Options::resolve(&self.settings, patch);
        if !self.settings.extra.is_empty() {
            let language = crate::theme::language_id_str(doc.language);
            result.semantic_highlighting = semantic_setting(
                self.settings.language_override_map(language).and_then(|map| map.get(SEMANTIC)),
                result.semantic_highlighting,
            );
            result.inlay_hints = inlay_setting(
                self.settings.language_override_map(language).and_then(|map| map.get(INLAY_HINTS)),
                result.inlay_hints,
            );
        }
        // The status bar can change indentation for just one open document.
        result.editor_tab_size = doc.tab_size;
        result
    }

    pub(crate) fn apply_resource_settings(&mut self) {
        self.folder_settings =
            Cache { user_writes: self.folder_settings.user_writes, ..Cache::default() };
        if self.workspace_file.is_some() || self.folders.len() > 1 {
            self.folder_settings.base = Arc::new(self.settings.files_exclude.clone());
            for (root, _) in &self.folders {
                self.folder_settings.roots.entry(root.clone()).or_default();
            }
        }
        self.apply_to_tabs(None);
    }

    fn apply_to_tabs(&mut self, only: Option<&Path>) {
        for index in 0..self.tabs.len() {
            let TabContent::Editor(doc) = &self.tabs[index].content else { continue };
            if only.is_some_and(|root| doc.path.as_ref().is_none_or(|p| !p.starts_with(root))) {
                continue;
            }
            let options = match doc.path.clone() {
                Some(path) => self.resource_options(&path),
                None => Options::resolve(&self.settings, None),
            };
            if let TabContent::Editor(doc) = &mut self.tabs[index].content {
                options.apply(doc);
            }
        }
    }

    pub(crate) fn reload_changed_settings(&mut self, changed: &[PathBuf]) {
        let mut refresh = false;
        for path in changed {
            if Some(path) == self.workspace_file.as_ref() {
                self.reload_workspace_settings();
                return;
            }
            if !path.ends_with(FOLDER_FILE) {
                continue;
            }
            let Some(root) = path.parent().and_then(Path::parent) else { continue };
            if self.workspace_file.is_none() && self.folders.len() <= 1 {
                if self.workspace_root.as_deref() == Some(root) {
                    self.reload_workspace_settings();
                    return;
                }
            } else if let Some(slot) = self.folder_settings.roots.get_mut(root) {
                *slot = Arc::default();
                self.apply_to_tabs(Some(root));
                refresh = true;
            }
        }
        if refresh {
            self.refresh_folder_results();
        }
    }
}
