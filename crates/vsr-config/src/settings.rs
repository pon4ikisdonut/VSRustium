use crate::jsonc::parse_jsonc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::Path;
use vsr_core::{Result, VsrError};

/// VS Code `editor.wordWrap` options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WordWrap {
    #[default]
    Off,
    On,
    WordWrapColumn,
    Bounded,
}

/// VS Code `editor.lineNumbers` options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LineNumbers {
    #[default]
    On,
    Off,
    Relative,
    Interval,
}

/// VS Code `editor.renderWhitespace` options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RenderWhitespace {
    None,
    Boundary,
    #[default]
    Selection,
    Trailing,
    All,
}

/// VS Code `editor.cursorBlinking` options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CursorBlinking {
    #[default]
    Blink,
    Smooth,
    Phase,
    Expand,
    Solid,
}

/// VS Code `editor.autoClosingBrackets` options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutoClosingBrackets {
    Always,
    #[default]
    LanguageDefined,
    BeforeWhitespace,
    Never,
}

/// VS Code `files.autoSave` options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutoSave {
    #[default]
    Off,
    AfterDelay,
    OnFocusChange,
    OnWindowChange,
}

/// VS Code `telemetry.telemetryLevel` options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TelemetryLevel {
    All,
    Error,
    Crash,
    #[default]
    Off,
}

/// One value in a VS Code `files.exclude` object. The glob is the map key.
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum FileExclusion {
    Enabled(bool),
    Sibling { when: String },
}

/// Default `files.exclude` map matching VS Code conventions.
#[must_use]
pub fn default_files_exclude() -> BTreeMap<String, FileExclusion> {
    let mut map = BTreeMap::new();
    for pattern in ["**/.git", "**/.svn", "**/.hg", "**/CVS", "**/.DS_Store", "**/Thumbs.db"] {
        map.insert(pattern.to_owned(), FileExclusion::Enabled(true));
    }
    map
}

/// Complete, resolved VSRustium settings compatible with VS Code `settings.json` keys.
///
/// Unknown VS Code keys are preserved losslessly in `extra`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(rename = "workbench.colorTheme", default = "default_color_theme")]
    pub workbench_color_theme: String,

    // An explicit null disables icons. Omitting it would restore Seti on reload.
    #[serde(rename = "workbench.iconTheme", default = "default_icon_theme")]
    pub workbench_icon_theme: Option<String>,

    #[serde(rename = "editor.fontSize", default = "default_editor_font_size")]
    pub editor_font_size: f32,

    #[serde(rename = "editor.fontFamily", default, skip_serializing_if = "Option::is_none")]
    pub editor_font_family: Option<String>,

    #[serde(rename = "editor.tabSize", default = "default_tab_size")]
    pub editor_tab_size: usize,

    #[serde(rename = "editor.insertSpaces", default = "default_true")]
    pub editor_insert_spaces: bool,

    #[serde(rename = "editor.emptySelectionClipboard", default = "default_true")]
    pub editor_empty_selection_clipboard: bool,

    #[serde(rename = "editor.wordWrap", default)]
    pub editor_word_wrap: WordWrap,

    #[serde(rename = "editor.lineNumbers", default)]
    pub editor_line_numbers: LineNumbers,

    #[serde(rename = "editor.minimap.enabled", default = "default_true")]
    pub editor_minimap_enabled: bool,

    #[serde(rename = "editor.stickyScroll.enabled", default = "default_true")]
    pub editor_sticky_scroll_enabled: bool,

    #[serde(rename = "editor.minimap.maxColumn", default = "default_editor_minimap_max_column")]
    pub editor_minimap_max_column: usize,

    #[serde(rename = "editor.minimap.scale", default = "default_editor_minimap_scale")]
    pub editor_minimap_scale: u8,

    #[serde(rename = "editor.renderWhitespace", default)]
    pub editor_render_whitespace: RenderWhitespace,

    #[serde(rename = "editor.cursorBlinking", default)]
    pub editor_cursor_blinking: CursorBlinking,

    #[serde(rename = "editor.bracketPairColorization.enabled", default = "default_true")]
    pub editor_bracket_pair_colorization_enabled: bool,

    #[serde(rename = "editor.autoClosingBrackets", default)]
    pub editor_auto_closing_brackets: AutoClosingBrackets,

    #[serde(rename = "editor.formatOnSave", default)]
    pub editor_format_on_save: bool,

    #[serde(rename = "files.autoSave", default)]
    pub files_auto_save: AutoSave,

    #[serde(rename = "files.trimTrailingWhitespace", default)]
    pub files_trim_trailing_whitespace: bool,

    #[serde(rename = "files.insertFinalNewline", default)]
    pub files_insert_final_newline: bool,

    #[serde(rename = "files.defaultLanguage", default, skip_serializing_if = "Option::is_none")]
    pub files_default_language: Option<String>,

    #[serde(rename = "files.exclude", default = "default_files_exclude")]
    pub files_exclude: BTreeMap<String, FileExclusion>,

    #[serde(rename = "terminal.integrated.fontSize", default = "default_terminal_font_size")]
    pub terminal_integrated_font_size: f32,

    #[serde(
        rename = "terminal.integrated.shell",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal_integrated_shell: Option<String>,

    #[serde(rename = "window.zoomLevel", default)]
    pub window_zoom_level: f32,

    #[serde(rename = "telemetry.telemetryLevel", default)]
    pub telemetry_telemetry_level: TelemetryLevel,

    /// Unknown VS Code settings preserved losslessly across load/patch/save cycles.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn default_icon_theme() -> Option<String> {
    Some("vs-seti".to_owned())
}

fn default_color_theme() -> String {
    "Default Dark Modern".to_owned()
}

const fn default_editor_font_size() -> f32 {
    14.0
}

const fn default_terminal_font_size() -> f32 {
    13.0
}

const fn default_tab_size() -> usize {
    4
}

const fn default_editor_minimap_max_column() -> usize {
    120
}

const fn default_editor_minimap_scale() -> u8 {
    1
}

const fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            workbench_color_theme: default_color_theme(),
            workbench_icon_theme: default_icon_theme(),
            editor_font_size: default_editor_font_size(),
            editor_font_family: None,
            editor_tab_size: default_tab_size(),
            editor_insert_spaces: true,
            editor_empty_selection_clipboard: true,
            editor_word_wrap: WordWrap::default(),
            editor_line_numbers: LineNumbers::default(),
            editor_minimap_enabled: true,
            editor_sticky_scroll_enabled: true,
            editor_minimap_max_column: default_editor_minimap_max_column(),
            editor_minimap_scale: default_editor_minimap_scale(),
            editor_render_whitespace: RenderWhitespace::default(),
            editor_cursor_blinking: CursorBlinking::default(),
            editor_bracket_pair_colorization_enabled: true,
            editor_auto_closing_brackets: AutoClosingBrackets::default(),
            editor_format_on_save: false,
            files_auto_save: AutoSave::default(),
            files_trim_trailing_whitespace: false,
            files_insert_final_newline: false,
            files_default_language: None,
            files_exclude: default_files_exclude(),
            terminal_integrated_font_size: default_terminal_font_size(),
            terminal_integrated_shell: None,
            window_zoom_level: 0.0,
            telemetry_telemetry_level: TelemetryLevel::Off,
            extra: Map::new(),
        }
    }
}

/// Partial update patch for VS Code `settings.json`.
///
/// Nullable fields use `Option<Option<T>>` with `serde_with::rust::double_option` so that:
/// - omitted property -> `None` (preserves existing value)
/// - explicit `null` -> `Some(None)` (clears existing nullable value)
/// - supplied value -> `Some(Some(value))` (replaces existing value)
///
/// Serialization omits only the outer `None`, preserving explicit `null` clears on the wire.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SettingsPatch {
    #[serde(rename = "workbench.colorTheme", default, skip_serializing_if = "Option::is_none")]
    pub workbench_color_theme: Option<String>,

    #[serde(
        rename = "workbench.iconTheme",
        default,
        with = "serde_with::rust::double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub workbench_icon_theme: Option<Option<String>>,

    #[serde(rename = "editor.fontSize", default, skip_serializing_if = "Option::is_none")]
    pub editor_font_size: Option<f32>,

    #[serde(
        rename = "editor.fontFamily",
        default,
        with = "serde_with::rust::double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub editor_font_family: Option<Option<String>>,

    #[serde(rename = "editor.tabSize", default, skip_serializing_if = "Option::is_none")]
    pub editor_tab_size: Option<usize>,

    #[serde(rename = "editor.insertSpaces", default, skip_serializing_if = "Option::is_none")]
    pub editor_insert_spaces: Option<bool>,

    #[serde(
        rename = "editor.emptySelectionClipboard",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub editor_empty_selection_clipboard: Option<bool>,

    #[serde(rename = "editor.wordWrap", default, skip_serializing_if = "Option::is_none")]
    pub editor_word_wrap: Option<WordWrap>,

    #[serde(rename = "editor.lineNumbers", default, skip_serializing_if = "Option::is_none")]
    pub editor_line_numbers: Option<LineNumbers>,

    #[serde(rename = "editor.minimap.enabled", default, skip_serializing_if = "Option::is_none")]
    pub editor_minimap_enabled: Option<bool>,

    #[serde(
        rename = "editor.stickyScroll.enabled",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub editor_sticky_scroll_enabled: Option<bool>,

    #[serde(rename = "editor.minimap.maxColumn", default, skip_serializing_if = "Option::is_none")]
    pub editor_minimap_max_column: Option<usize>,

    #[serde(rename = "editor.minimap.scale", default, skip_serializing_if = "Option::is_none")]
    pub editor_minimap_scale: Option<u8>,

    #[serde(rename = "editor.renderWhitespace", default, skip_serializing_if = "Option::is_none")]
    pub editor_render_whitespace: Option<RenderWhitespace>,

    #[serde(rename = "editor.cursorBlinking", default, skip_serializing_if = "Option::is_none")]
    pub editor_cursor_blinking: Option<CursorBlinking>,

    #[serde(
        rename = "editor.bracketPairColorization.enabled",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub editor_bracket_pair_colorization_enabled: Option<bool>,

    #[serde(
        rename = "editor.autoClosingBrackets",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub editor_auto_closing_brackets: Option<AutoClosingBrackets>,

    #[serde(rename = "editor.formatOnSave", default, skip_serializing_if = "Option::is_none")]
    pub editor_format_on_save: Option<bool>,

    #[serde(rename = "files.autoSave", default, skip_serializing_if = "Option::is_none")]
    pub files_auto_save: Option<AutoSave>,

    #[serde(
        rename = "files.trimTrailingWhitespace",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub files_trim_trailing_whitespace: Option<bool>,

    #[serde(rename = "files.insertFinalNewline", default, skip_serializing_if = "Option::is_none")]
    pub files_insert_final_newline: Option<bool>,

    #[serde(
        rename = "files.defaultLanguage",
        default,
        with = "serde_with::rust::double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub files_default_language: Option<Option<String>>,

    #[serde(rename = "files.exclude", default, skip_serializing_if = "Option::is_none")]
    pub files_exclude: Option<BTreeMap<String, FileExclusion>>,

    #[serde(
        rename = "terminal.integrated.fontSize",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal_integrated_font_size: Option<f32>,

    #[serde(
        rename = "terminal.integrated.shell",
        default,
        with = "serde_with::rust::double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal_integrated_shell: Option<Option<String>>,

    #[serde(rename = "window.zoomLevel", default, skip_serializing_if = "Option::is_none")]
    pub window_zoom_level: Option<f32>,

    #[serde(rename = "telemetry.telemetryLevel", default, skip_serializing_if = "Option::is_none")]
    pub telemetry_telemetry_level: Option<TelemetryLevel>,

    /// Unknown keys preserved for lossless round-tripping.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SettingsPatch {
    /// Parses a JSONC string into a [`SettingsPatch`].
    pub fn from_jsonc(input: &str) -> Result<Self> {
        parse_jsonc(input)
    }

    /// Validates numeric ranges in the patch before mutating stored settings.
    pub fn validate(&self) -> Result<()> {
        if let Some(size) = self.editor_font_size {
            if !size.is_finite() || !(6.0..=72.0).contains(&size) {
                return Err(VsrError::Config(format!(
                    "editor.fontSize must be between 6 and 72 (got {size})"
                )));
            }
        }
        if let Some(tab_size) = self.editor_tab_size {
            if !(1..=16).contains(&tab_size) {
                return Err(VsrError::Config(format!(
                    "editor.tabSize must be between 1 and 16 (got {tab_size})"
                )));
            }
        }
        if let Some(max_column) = self.editor_minimap_max_column {
            if !(1..=10_000).contains(&max_column) {
                return Err(VsrError::Config(format!(
                    "editor.minimap.maxColumn must be between 1 and 10000 (got {max_column})"
                )));
            }
        }
        if let Some(scale) = self.editor_minimap_scale {
            if !(1..=3).contains(&scale) {
                return Err(VsrError::Config(format!(
                    "editor.minimap.scale must be 1, 2, or 3 (got {scale})"
                )));
            }
        }
        if let Some(size) = self.terminal_integrated_font_size {
            if !size.is_finite() || !(6.0..=72.0).contains(&size) {
                return Err(VsrError::Config(format!(
                    "terminal.integrated.fontSize must be between 6 and 72 (got {size})"
                )));
            }
        }
        if let Some(zoom) = self.window_zoom_level {
            if !zoom.is_finite() || !(-5.0..=5.0).contains(&zoom) {
                return Err(VsrError::Config(format!(
                    "window.zoomLevel must be between -5 and 5 (got {zoom})"
                )));
            }
        }
        Ok(())
    }
}

impl Settings {
    /// Parses a JSONC settings document and overlays it onto default settings.
    pub fn from_jsonc(input: &str) -> Result<Self> {
        let patch = SettingsPatch::from_jsonc(input)?;
        let mut settings = Self::default();
        settings.apply_patch(patch)?;
        Ok(settings)
    }

    /// Validates and applies a [`SettingsPatch`] onto `self`.
    ///
    /// Omitted fields remain unchanged; explicit `null` clears nullable fields;
    /// unknown keys are merged into `extra`.
    pub fn apply_patch(&mut self, patch: SettingsPatch) -> Result<()> {
        patch.validate()?;

        if let Some(v) = patch.workbench_color_theme {
            self.workbench_color_theme = v;
        }
        if let Some(v) = patch.workbench_icon_theme {
            self.workbench_icon_theme = v;
        }
        if let Some(v) = patch.editor_font_size {
            self.editor_font_size = v;
        }
        if let Some(v) = patch.editor_font_family {
            self.editor_font_family = v;
        }
        if let Some(v) = patch.editor_tab_size {
            self.editor_tab_size = v;
        }
        if let Some(v) = patch.editor_insert_spaces {
            self.editor_insert_spaces = v;
        }
        if let Some(v) = patch.editor_empty_selection_clipboard {
            self.editor_empty_selection_clipboard = v;
        }
        if let Some(v) = patch.editor_word_wrap {
            self.editor_word_wrap = v;
        }
        if let Some(v) = patch.editor_line_numbers {
            self.editor_line_numbers = v;
        }
        if let Some(v) = patch.editor_minimap_enabled {
            self.editor_minimap_enabled = v;
        }
        if let Some(v) = patch.editor_sticky_scroll_enabled {
            self.editor_sticky_scroll_enabled = v;
        }
        if let Some(v) = patch.editor_minimap_max_column {
            self.editor_minimap_max_column = v;
        }
        if let Some(v) = patch.editor_minimap_scale {
            self.editor_minimap_scale = v;
        }
        if let Some(v) = patch.editor_render_whitespace {
            self.editor_render_whitespace = v;
        }
        if let Some(v) = patch.editor_cursor_blinking {
            self.editor_cursor_blinking = v;
        }
        if let Some(v) = patch.editor_bracket_pair_colorization_enabled {
            self.editor_bracket_pair_colorization_enabled = v;
        }
        if let Some(v) = patch.editor_auto_closing_brackets {
            self.editor_auto_closing_brackets = v;
        }
        if let Some(v) = patch.editor_format_on_save {
            self.editor_format_on_save = v;
        }
        if let Some(v) = patch.files_auto_save {
            self.files_auto_save = v;
        }
        if let Some(v) = patch.files_trim_trailing_whitespace {
            self.files_trim_trailing_whitespace = v;
        }
        if let Some(v) = patch.files_insert_final_newline {
            self.files_insert_final_newline = v;
        }
        if let Some(v) = patch.files_default_language {
            self.files_default_language = v;
        }
        if let Some(v) = patch.files_exclude {
            self.files_exclude = v;
        }
        if let Some(v) = patch.terminal_integrated_font_size {
            self.terminal_integrated_font_size = v;
        }
        if let Some(v) = patch.terminal_integrated_shell {
            self.terminal_integrated_shell = v;
        }
        if let Some(v) = patch.window_zoom_level {
            self.window_zoom_level = v;
        }
        if let Some(v) = patch.telemetry_telemetry_level {
            self.telemetry_telemetry_level = v;
        }
        for (k, v) in patch.extra {
            self.extra.insert(k, v);
        }

        Ok(())
    }

    /// Loads settings from a JSONC file, returning defaults if the file does not exist.
    pub fn load_from_file(path: &Path) -> Result<Self> {
        let Some(raw) = crate::files::optional(path)? else {
            return Ok(Self::default());
        };
        Self::from_jsonc(&raw)
    }

    /// Serializes settings to pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String> {
        serde_json::to_string_pretty(self).map_err(|e| VsrError::Json(e.to_string()))
    }

    /// Saves settings as pretty-printed JSON, creating parent directories if needed.
    pub fn save_to_file(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| VsrError::io_path(parent, e))?;
        }
        let content = self.to_json_pretty()?;
        std::fs::write(path, format!("{content}\n")).map_err(|e| VsrError::io_path(path, e))
    }

    /// Returns the unconditional `files.exclude` patterns.
    #[must_use]
    pub fn active_exclude_globs(&self) -> Vec<String> {
        self.files_exclude
            .iter()
            .filter(|(_, enabled)| matches!(enabled, FileExclusion::Enabled(true)))
            .map(|(glob, _)| glob.clone())
            .collect()
    }

    /// Conditional rules are resolved separately, once the containing folder is known.
    #[must_use]
    pub fn sibling_exclude_globs(&self) -> Vec<(String, String)> {
        self.files_exclude
            .iter()
            .filter_map(|(glob, value)| match value {
                FileExclusion::Sibling { when } => Some((glob.clone(), when.clone())),
                FileExclusion::Enabled(_) => None,
            })
            .collect()
    }

    /// Returns a copy of the raw per-language override map (e.g. `"[rust]"`, `"[python]"`)
    /// stored in `extra`, if present.
    #[must_use]
    pub fn language_override_map(&self, language_id: &str) -> Option<&Map<String, Value>> {
        let key = if language_id.starts_with('[') && language_id.ends_with(']') {
            language_id.to_owned()
        } else {
            format!("[{language_id}]")
        };
        self.extra.get(&key).and_then(Value::as_object)
    }

    /// Parses the per-language override block (e.g. `"[rust]"`) as a [`SettingsPatch`].
    pub fn language_override_patch(&self, language_id: &str) -> Result<Option<SettingsPatch>> {
        let Some(map) = self.language_override_map(language_id) else {
            return Ok(None);
        };
        let patch: SettingsPatch = serde_json::from_value(Value::Object(map.clone()))
            .map_err(|e| VsrError::Json(e.to_string()))?;
        patch.validate()?;
        Ok(Some(patch))
    }

    /// Returns a resolved [`Settings`] copy with per-language overrides (e.g. `"[rust]"`) applied.
    pub fn for_language(&self, language_id: &str) -> Result<Self> {
        let mut resolved = self.clone();
        if let Some(patch) = self.language_override_patch(language_id)? {
            resolved.apply_patch(patch)?;
        }
        Ok(resolved)
    }

    /// Overlays a JSONC file onto `self` using partial-update semantics (if the file exists).
    pub fn merge_from_file(&mut self, path: &Path) -> Result<bool> {
        let Some(raw) = crate::files::optional(path)? else {
            return Ok(false);
        };
        let patch = SettingsPatch::from_jsonc(&raw)?;
        self.apply_patch(patch)?;
        Ok(true)
    }
}

/// Loads user `settings.json` and merges workspace `<workspace_root>/.vscode/settings.json`
/// on top using VS Code partial-update semantics (preserving omitted keys and clearing `null`).
pub fn load_merged_settings(user_path: &Path, workspace_root: Option<&Path>) -> Result<Settings> {
    let mut settings = Settings::load_from_file(user_path)?;
    if let Some(root) = workspace_root {
        let workspace_settings = root.join(".vscode").join("settings.json");
        let _ = settings.merge_from_file(&workspace_settings)?;
    }
    Ok(settings)
}
