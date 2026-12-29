//! Maps `vsr-config::ColorTheme` into cached `egui::Color32` values, `egui::Visuals`,
//! syntax token colors, and crisp language badges.
//!
//! Syntax-only highlighting uses a modifier-free lookup. A server's semantic
//! tokens use its actual legend and modifiers, including language-specific types.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use egui::{Color32, Context, CornerRadius, Stroke, Visuals};
use vsr_config::theme::parse_semantic_token_color_value;
use vsr_config::{
    parse_hex_color, ColorTheme, Rgba, SemanticTokenColor, SemanticTokenSelector, ThemeKind,
};
use vsr_core::{DiagnosticSeverity, LanguageId};
use vsr_git::GitFileState;
use vsr_syntax::HighlightKind;

/// Every [`LanguageId`] variant, for pre-resolving semantic token colors.
pub(crate) const ALL_LANGUAGES: &[LanguageId] = &[
    LanguageId::Rust,
    LanguageId::TypeScript,
    LanguageId::JavaScript,
    LanguageId::Tsx,
    LanguageId::Jsx,
    LanguageId::Json,
    LanguageId::Jsonc,
    LanguageId::Toml,
    LanguageId::Yaml,
    LanguageId::Python,
    LanguageId::Go,
    LanguageId::C,
    LanguageId::Cpp,
    LanguageId::Html,
    LanguageId::Css,
    LanguageId::Markdown,
    LanguageId::Shell,
    LanguageId::Sql,
    LanguageId::PlainText,
];

/// Every [`HighlightKind`] variant, for pre-resolving semantic token colors.
const ALL_HIGHLIGHT_KINDS: &[HighlightKind] = &[
    HighlightKind::Keyword,
    HighlightKind::ControlKeyword,
    HighlightKind::Type,
    HighlightKind::Function,
    HighlightKind::Method,
    HighlightKind::Variable,
    HighlightKind::Parameter,
    HighlightKind::Property,
    HighlightKind::Field,
    HighlightKind::Constant,
    HighlightKind::Number,
    HighlightKind::String,
    HighlightKind::Escape,
    HighlightKind::Comment,
    HighlightKind::Operator,
    HighlightKind::Punctuation,
    HighlightKind::Attribute,
    HighlightKind::Macro,
    HighlightKind::Lifetime,
    HighlightKind::Namespace,
    HighlightKind::Tag,
    HighlightKind::Regex,
    HighlightKind::Embedded,
    HighlightKind::Plain,
];

/// Maps a [`LanguageId`] to its VS Code language identifier (the same strings
/// used by `semanticTokenColors` selectors such as `rust.variable`).
#[must_use]
pub const fn language_id_str(lang: LanguageId) -> &'static str {
    match lang {
        LanguageId::Rust => "rust",
        LanguageId::TypeScript => "typescript",
        LanguageId::JavaScript => "javascript",
        LanguageId::Tsx => "typescriptreact",
        LanguageId::Jsx => "javascriptreact",
        LanguageId::Json => "json",
        LanguageId::Jsonc => "jsonc",
        LanguageId::Toml => "toml",
        LanguageId::Yaml => "yaml",
        LanguageId::Python => "python",
        LanguageId::Go => "go",
        LanguageId::C => "c",
        LanguageId::Cpp => "cpp",
        LanguageId::Html => "html",
        LanguageId::Css => "css",
        LanguageId::Markdown => "markdown",
        LanguageId::Shell => "shellscript",
        LanguageId::Sql => "sql",
        LanguageId::PlainText => "plaintext",
    }
}

/// Maps a [`HighlightKind`] to the LSP semantic token type a theme's
/// `semanticTokenColors` selector would use for it.
///
/// This is a documented correspondence, not invented metadata: the highlighter
/// only ever reports these kinds, and each mapping picks the standard LSP token
/// type with the same meaning (`Field`/`Constant` have no dedicated LSP type, so
/// they map to `property`/`variable` exactly as VS Code does). Kinds without a
/// standard LSP token type (`Escape`, `Punctuation`, `Lifetime`, `Tag`,
/// `Embedded`, `Plain`) return `None` and never receive semantic overrides.
///
/// Modifiers are never part of this mapping: `HighlightSpan` has no modifier
/// information, so resolution uses an empty modifier set.
#[must_use]
pub const fn semantic_token_type(kind: HighlightKind) -> Option<&'static str> {
    match kind {
        HighlightKind::Keyword | HighlightKind::ControlKeyword => Some("keyword"),
        HighlightKind::Type => Some("type"),
        HighlightKind::Function => Some("function"),
        HighlightKind::Method => Some("method"),
        HighlightKind::Variable | HighlightKind::Constant => Some("variable"),
        HighlightKind::Parameter => Some("parameter"),
        HighlightKind::Property | HighlightKind::Field => Some("property"),
        HighlightKind::Number => Some("number"),
        HighlightKind::String => Some("string"),
        HighlightKind::Comment => Some("comment"),
        HighlightKind::Operator => Some("operator"),
        HighlightKind::Attribute => Some("decorator"),
        HighlightKind::Macro => Some("macro"),
        HighlightKind::Namespace => Some("namespace"),
        HighlightKind::Regex => Some("regexp"),
        HighlightKind::Escape
        | HighlightKind::Punctuation
        | HighlightKind::Lifetime
        | HighlightKind::Tag
        | HighlightKind::Embedded
        | HighlightKind::Plain => None,
    }
}

#[derive(Debug)]
struct SemanticRule {
    selector: SemanticTokenSelector,
    foreground: Option<Color32>,
}

impl SemanticRule {
    fn compile(theme: &ColorTheme) -> Vec<Self> {
        let mut rules = Vec::new();
        for (key, value) in &theme.raw_semantic_token_colors {
            let Some(selector) = SemanticTokenSelector::parse(key) else { continue };
            let Some(value) = parse_semantic_token_color_value(value) else { continue };
            let foreground = match value {
                SemanticTokenColor::Foreground(hex)
                | SemanticTokenColor::Settings { foreground: Some(hex), .. } => {
                    parse_hex_color(&hex).map(rgba_to_color32)
                }
                _ => None,
            };
            // Also accept VS Code wildcard modifier rules alongside legacy
            // dotted language selectors ("*.declaration" as a literal type).
            if let Some(modifier) = key.strip_prefix("*.") {
                if vsr_config::KNOWN_TOKEN_MODIFIERS.contains(&modifier) {
                    if let Some(wildcard) = SemanticTokenSelector::parse(&format!("{key}:*")) {
                        rules.push(Self { selector: wildcard, foreground });
                    }
                }
            }
            rules.push(Self { selector, foreground });
        }
        // Stable sort retains the config resolver's lexical tie-break.
        rules.sort_by_key(|rule| std::cmp::Reverse(rule.selector.specificity()));
        rules
    }
}

/// Use the theme's ordinary syntax palette even when it has no explicit semantic rules.
fn server_kind(name: &str, modifiers: &[&str]) -> Option<HighlightKind> {
    use HighlightKind as K;
    Some(match name {
        "namespace" => K::Namespace,
        "type" | "class" | "enum" | "struct" | "interface" | "typeParameter" | "builtinType"
        | "typeAlias" | "union" | "selfTypeKeyword" => K::Type,
        "enumMember" | "const" | "boolean" => K::Constant,
        "variable" if modifiers.contains(&"readonly") || modifiers.contains(&"constant") => {
            K::Constant
        }
        "variable" => K::Variable,
        "parameter" => K::Parameter,
        "property" | "event" => K::Property,
        "function" => K::Function,
        "method" => K::Method,
        "keyword" if modifiers.contains(&"controlFlow") => K::ControlKeyword,
        "keyword" | "modifier" | "selfKeyword" => K::Keyword,
        "macro" => K::Macro,
        "attribute" | "decorator" => K::Attribute,
        "comment" => K::Comment,
        "string" | "character" => K::String,
        "number" => K::Number,
        "regexp" => K::Regex,
        "operator" => K::Operator,
        "lifetime" => K::Lifetime,
        "escapeSequence" => K::Escape,
        _ => return None,
    })
}

/// Converts a hex color string to `Color32`, falling back to `fallback`.
pub fn hex_to_color32(hex: &str, fallback: Color32) -> Color32 {
    parse_hex_color(hex).map_or(fallback, rgba_to_color32)
}

/// Converts a `vsr_config::Rgba` to `egui::Color32`.
pub fn rgba_to_color32(c: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

/// Converts a `Color32` back into `[r, g, b]` for terminal palette defaults.
pub const fn color32_to_rgb(c: Color32) -> [u8; 3] {
    [c.r(), c.g(), c.b()]
}

/// Only built-in IDs are supported. A null preference disables file icons.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FileIconTheme {
    #[default]
    Seti,
    Minimal,
    Hidden,
}

impl FileIconTheme {
    pub(crate) const ALL: [Self; 3] = [Self::Seti, Self::Minimal, Self::Hidden];

    pub(crate) fn from_id(id: Option<&str>) -> Option<Self> {
        Self::ALL.into_iter().find(|theme| theme.id() == id)
    }

    pub(crate) fn id(self) -> Option<&'static str> {
        match self {
            Self::Seti => Some("vs-seti"),
            Self::Minimal => Some("vsrustium-minimal"),
            Self::Hidden => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Seti => "Seti (Visual Studio Code)",
            Self::Minimal => "Minimal (Monochrome)",
            Self::Hidden => "None",
        }
    }

    pub(crate) fn visible(self) -> bool {
        self != Self::Hidden
    }
}

/// Pre-parsed `Color32` cache for a [`ColorTheme`] so rendering does zero hex parsing per frame.
#[derive(Debug, Clone)]
pub struct ThemePalette {
    pub(crate) file_icons: FileIconTheme,
    pub id: String,
    pub name: String,
    pub kind: ThemeKind,
    pub is_dark: bool,

    // Global chrome
    pub foreground: Color32,
    pub border: Color32,
    pub focus_border: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_foreground: Color32,
    pub muted_fg: Color32,

    // Title bar & Command Center
    pub title_bar_bg: Color32,
    pub title_bar_fg: Color32,
    pub title_bar_border: Color32,
    pub command_center_bg: Color32,
    pub command_center_border: Color32,

    // Activity bar
    pub activity_bar_bg: Color32,
    pub activity_bar_fg: Color32,
    pub activity_bar_inactive_fg: Color32,
    pub activity_bar_border: Color32,
    pub activity_bar_active_border: Color32,
    pub badge_bg: Color32,
    pub badge_fg: Color32,

    // Side bar
    pub side_bar_bg: Color32,
    pub side_bar_fg: Color32,
    pub side_bar_border: Color32,
    pub side_bar_section_header_bg: Color32,
    pub list_hover_bg: Color32,
    pub list_active_selection_bg: Color32,
    pub list_active_selection_fg: Color32,

    // Tabs & Breadcrumbs
    pub tab_bar_bg: Color32,
    pub tab_active_bg: Color32,
    pub tab_active_fg: Color32,
    pub tab_active_border_top: Color32,
    pub tab_inactive_bg: Color32,
    pub tab_inactive_fg: Color32,
    pub tab_border: Color32,
    pub tab_modified_dot: Color32,
    pub breadcrumb_fg: Color32,

    // Editor
    pub editor_bg: Color32,
    pub editor_fg: Color32,
    pub editor_cursor: Color32,
    pub editor_selection_bg: Color32,
    pub editor_selection_fg: Option<Color32>,
    pub editor_line_highlight_bg: Color32,
    pub editor_gutter_bg: Color32,
    pub editor_line_number_fg: Color32,
    pub editor_line_number_active_fg: Color32,
    pub editor_indent_guide: Color32,
    pub editor_indent_guide_active: Color32,
    pub editor_find_match_bg: Color32,
    pub editor_find_match_highlight_bg: Color32,
    pub editor_bracket_match_bg: Color32,
    pub editor_bracket_match_border: Color32,
    pub editor_whitespace_fg: Color32,
    pub bracket_pair_1: Color32,
    pub bracket_pair_2: Color32,
    pub bracket_pair_3: Color32,

    // Diagnostics & Git
    pub error_fg: Color32,
    pub warning_fg: Color32,
    pub info_fg: Color32,
    pub hint_fg: Color32,
    pub git_added: Color32,
    pub git_modified: Color32,
    pub git_deleted: Color32,
    pub git_untracked: Color32,
    pub git_conflict: Color32,

    // Panel / Terminal
    pub panel_bg: Color32,
    pub panel_border: Color32,
    pub panel_title_active_fg: Color32,
    pub panel_title_inactive_fg: Color32,
    pub panel_title_active_border: Color32,
    pub terminal_bg: Color32,
    pub terminal_fg: Color32,
    pub terminal_cursor: Color32,

    // Status bar
    pub status_bar_bg: Color32,
    pub status_bar_fg: Color32,
    pub status_bar_border: Color32,
    pub status_bar_no_folder_bg: Color32,

    // Inputs & Scrollbars
    pub input_bg: Color32,
    pub input_fg: Color32,
    pub input_border: Color32,
    pub scrollbar_slider_bg: Color32,
    pub scrollbar_slider_hover_bg: Color32,

    // Syntax token colors
    pub tok_keyword: Color32,
    pub tok_control_keyword: Color32,
    pub tok_type_name: Color32,
    pub tok_function: Color32,
    pub tok_method: Color32,
    pub tok_variable: Color32,
    pub tok_parameter: Color32,
    pub tok_property: Color32,
    pub tok_field: Color32,
    pub tok_constant: Color32,
    pub tok_number: Color32,
    pub tok_string: Color32,
    pub tok_escape: Color32,
    pub tok_comment: Color32,
    pub tok_operator: Color32,
    pub tok_punctuation: Color32,
    pub tok_attribute: Color32,
    pub tok_macro_name: Color32,
    pub tok_lifetime: Color32,
    pub tok_namespace: Color32,
    pub tok_tag: Color32,
    pub tok_regex: Color32,
    pub tok_embedded: Color32,
    pub tok_plain: Color32,

    /// Pre-resolved `semanticTokenColors` overrides keyed by `(language, kind)`.
    ///
    /// Populated by [`ThemePalette::from_theme`] via
    /// [`ColorTheme::semantic_token_color`] with an empty modifier list (the
    /// highlighter supplies no modifiers). A missing entry means no rule
    /// matched, so rendering falls back to the regular TextMate token color.
    semantic_colors: Arc<HashMap<(LanguageId, HighlightKind), Color32>>,
    semantic_rules: Arc<Vec<SemanticRule>>,
    pub(crate) semantic_enabled: bool,
    pub(crate) revision: u64,
}

impl ThemePalette {
    pub(crate) fn for_settings(theme: &ColorTheme, settings: &vsr_config::Settings) -> Self {
        Self {
            file_icons: FileIconTheme::from_id(settings.workbench_icon_theme.as_deref())
                .unwrap_or_default(),
            ..Self::from_theme(theme)
        }
    }

    /// Builds a cached palette from a [`ColorTheme`].
    pub fn from_theme(theme: &ColorTheme) -> Self {
        let c = &theme.colors;
        let t = &theme.token_colors;
        let is_dark = theme.kind.is_dark();
        let fg_fb = if is_dark {
            Color32::from_rgb(0xCC, 0xCC, 0xCC)
        } else {
            Color32::from_rgb(0x3B, 0x3B, 0x3B)
        };
        let bg_fb = if is_dark { Color32::from_rgb(0x1F, 0x1F, 0x1F) } else { Color32::WHITE };
        let foreground = hex_to_color32(&c.foreground, fg_fb);
        let muted_fg = if is_dark {
            Color32::from_rgba_unmultiplied(foreground.r(), foreground.g(), foreground.b(), 155)
        } else {
            Color32::from_rgba_unmultiplied(foreground.r(), foreground.g(), foreground.b(), 170)
        };

        // Rebuilding a theme also changes its revision for same-name customizations.
        static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);
        let semantic_rules = SemanticRule::compile(theme);
        let mut semantic_colors = HashMap::new();
        for &lang in ALL_LANGUAGES {
            for &kind in ALL_HIGHLIGHT_KINDS {
                let Some(token_type) = semantic_token_type(kind) else {
                    continue;
                };
                if let Some(color) = semantic_rules
                    .iter()
                    .find(|r| r.selector.matches(Some(language_id_str(lang)), token_type, &[]))
                    .and_then(|r| r.foreground)
                {
                    semantic_colors.insert((lang, kind), color);
                }
            }
        }

        Self {
            file_icons: FileIconTheme::default(),
            id: theme.id.clone(),
            name: theme.name.clone(),
            kind: theme.kind,
            is_dark,

            foreground,
            border: hex_to_color32(&c.border, Color32::from_rgb(0x2B, 0x2B, 0x2B)),
            focus_border: hex_to_color32(&c.focus_border, Color32::from_rgb(0x00, 0x78, 0xD4)),
            accent: hex_to_color32(&c.accent, Color32::from_rgb(0x00, 0x78, 0xD4)),
            accent_hover: hex_to_color32(&c.accent_hover, Color32::from_rgb(0x02, 0x6E, 0xC1)),
            accent_foreground: hex_to_color32(&c.accent_foreground, Color32::WHITE),
            muted_fg,

            title_bar_bg: hex_to_color32(&c.title_bar_bg, bg_fb),
            title_bar_fg: hex_to_color32(&c.title_bar_fg, foreground),
            title_bar_border: hex_to_color32(
                &c.title_bar_border,
                Color32::from_rgb(0x2B, 0x2B, 0x2B),
            ),
            command_center_bg: hex_to_color32(&c.command_center_bg, bg_fb),
            command_center_border: hex_to_color32(
                &c.command_center_border,
                Color32::from_rgb(0x3C, 0x3C, 0x3C),
            ),

            activity_bar_bg: hex_to_color32(&c.activity_bar_bg, bg_fb),
            activity_bar_fg: hex_to_color32(&c.activity_bar_fg, foreground),
            activity_bar_inactive_fg: hex_to_color32(&c.activity_bar_inactive_fg, muted_fg),
            activity_bar_border: hex_to_color32(
                &c.activity_bar_border,
                Color32::from_rgb(0x2B, 0x2B, 0x2B),
            ),
            activity_bar_active_border: hex_to_color32(
                &c.activity_bar_active_border,
                Color32::from_rgb(0x00, 0x78, 0xD4),
            ),
            badge_bg: hex_to_color32(&c.badge_bg, Color32::from_rgb(0x00, 0x78, 0xD4)),
            badge_fg: hex_to_color32(&c.badge_fg, Color32::WHITE),

            side_bar_bg: hex_to_color32(&c.side_bar_bg, bg_fb),
            side_bar_fg: hex_to_color32(&c.side_bar_fg, foreground),
            side_bar_border: hex_to_color32(
                &c.side_bar_border,
                Color32::from_rgb(0x2B, 0x2B, 0x2B),
            ),
            side_bar_section_header_bg: hex_to_color32(&c.side_bar_section_header_bg, bg_fb),
            list_hover_bg: hex_to_color32(&c.list_hover_bg, Color32::from_white_alpha(18)),
            list_active_selection_bg: hex_to_color32(
                &c.list_active_selection_bg,
                Color32::from_rgb(0x04, 0x39, 0x5E),
            ),
            list_active_selection_fg: hex_to_color32(&c.list_active_selection_fg, Color32::WHITE),

            tab_bar_bg: hex_to_color32(&c.tab_bar_bg, bg_fb),
            tab_active_bg: hex_to_color32(&c.tab_active_bg, bg_fb),
            tab_active_fg: hex_to_color32(&c.tab_active_fg, foreground),
            tab_active_border_top: hex_to_color32(
                &c.tab_active_border_top,
                Color32::from_rgb(0x00, 0x78, 0xD4),
            ),
            tab_inactive_bg: hex_to_color32(&c.tab_inactive_bg, bg_fb),
            tab_inactive_fg: hex_to_color32(&c.tab_inactive_fg, muted_fg),
            tab_border: hex_to_color32(&c.tab_border, Color32::from_rgb(0x2B, 0x2B, 0x2B)),
            tab_modified_dot: hex_to_color32(&c.tab_modified_dot, foreground),
            breadcrumb_fg: hex_to_color32(&c.breadcrumb_fg, muted_fg),

            editor_bg: hex_to_color32(&c.editor_bg, bg_fb),
            editor_fg: hex_to_color32(&c.editor_fg, foreground),
            editor_cursor: hex_to_color32(&c.editor_cursor, foreground),
            editor_selection_bg: hex_to_color32(
                &c.editor_selection_bg,
                Color32::from_rgba_unmultiplied(0x26, 0x4F, 0x78, 180),
            ),
            editor_line_highlight_bg: hex_to_color32(
                &c.editor_line_highlight_bg,
                Color32::from_white_alpha(12),
            ),
            editor_gutter_bg: hex_to_color32(&c.editor_gutter_bg, bg_fb),
            editor_line_number_fg: hex_to_color32(&c.editor_line_number_fg, muted_fg),
            editor_line_number_active_fg: hex_to_color32(
                &c.editor_line_number_active_fg,
                foreground,
            ),
            editor_indent_guide: hex_to_color32(
                &c.editor_indent_guide,
                Color32::from_white_alpha(28),
            ),
            editor_indent_guide_active: hex_to_color32(
                &c.editor_indent_guide_active,
                Color32::from_white_alpha(64),
            ),
            editor_find_match_bg: hex_to_color32(
                &c.editor_find_match_bg,
                Color32::from_rgba_unmultiplied(0x51, 0x5C, 0x6A, 180),
            ),
            editor_find_match_highlight_bg: hex_to_color32(
                &c.editor_find_match_highlight_bg,
                Color32::from_rgba_unmultiplied(0xEA, 0x5C, 0x00, 90),
            ),
            editor_bracket_match_bg: hex_to_color32(
                &c.editor_bracket_match_bg,
                Color32::from_white_alpha(24),
            ),
            editor_bracket_match_border: hex_to_color32(
                &c.editor_bracket_match_border,
                Color32::from_rgb(0x88, 0x88, 0x88),
            ),
            editor_whitespace_fg: hex_to_color32(
                &c.editor_whitespace_fg,
                Color32::from_white_alpha(40),
            ),
            bracket_pair_1: hex_to_color32(&c.bracket_pair_1, Color32::from_rgb(0xFF, 0xD7, 0x00)),
            bracket_pair_2: hex_to_color32(&c.bracket_pair_2, Color32::from_rgb(0xDA, 0x70, 0xD6)),
            bracket_pair_3: hex_to_color32(&c.bracket_pair_3, Color32::from_rgb(0x17, 0x9F, 0xFF)),

            error_fg: hex_to_color32(&c.error_fg, Color32::from_rgb(0xF1, 0x4C, 0x4C)),
            warning_fg: hex_to_color32(&c.warning_fg, Color32::from_rgb(0xCC, 0xA7, 0x00)),
            info_fg: hex_to_color32(&c.info_fg, Color32::from_rgb(0x37, 0x94, 0xFF)),
            hint_fg: hex_to_color32(&c.hint_fg, muted_fg),
            git_added: hex_to_color32(&c.git_added, Color32::from_rgb(0x81, 0xB8, 0x8B)),
            git_modified: hex_to_color32(&c.git_modified, Color32::from_rgb(0xE2, 0xC0, 0x8D)),
            git_deleted: hex_to_color32(&c.git_deleted, Color32::from_rgb(0xC7, 0x4E, 0x39)),
            git_untracked: hex_to_color32(&c.git_untracked, Color32::from_rgb(0x73, 0xC9, 0x91)),
            git_conflict: hex_to_color32(&c.git_conflict, Color32::from_rgb(0xE4, 0x67, 0x6B)),

            panel_bg: hex_to_color32(&c.panel_bg, bg_fb),
            panel_border: hex_to_color32(&c.panel_border, Color32::from_rgb(0x2B, 0x2B, 0x2B)),
            panel_title_active_fg: hex_to_color32(&c.panel_title_active_fg, foreground),
            panel_title_inactive_fg: hex_to_color32(&c.panel_title_inactive_fg, muted_fg),
            panel_title_active_border: hex_to_color32(
                &c.panel_title_active_border,
                Color32::from_rgb(0x00, 0x78, 0xD4),
            ),
            terminal_bg: hex_to_color32(&c.terminal_bg, bg_fb),
            terminal_fg: hex_to_color32(&c.terminal_fg, foreground),
            terminal_cursor: hex_to_color32(&c.terminal_cursor, foreground),

            status_bar_bg: hex_to_color32(&c.status_bar_bg, Color32::from_rgb(0x18, 0x18, 0x18)),
            status_bar_fg: hex_to_color32(&c.status_bar_fg, foreground),
            status_bar_border: hex_to_color32(
                &c.status_bar_border,
                Color32::from_rgb(0x2B, 0x2B, 0x2B),
            ),
            status_bar_no_folder_bg: hex_to_color32(
                &c.status_bar_no_folder_bg,
                Color32::from_rgb(0x68, 0x21, 0x7A),
            ),

            input_bg: hex_to_color32(&c.input_bg, bg_fb),
            input_fg: hex_to_color32(&c.input_fg, foreground),
            input_border: hex_to_color32(&c.input_border, Color32::from_rgb(0x3C, 0x3C, 0x3C)),
            scrollbar_slider_bg: hex_to_color32(
                &c.scrollbar_slider_bg,
                Color32::from_white_alpha(38),
            ),
            scrollbar_slider_hover_bg: hex_to_color32(
                &c.scrollbar_slider_hover_bg,
                Color32::from_white_alpha(64),
            ),

            tok_keyword: hex_to_color32(&t.keyword, foreground),
            tok_control_keyword: hex_to_color32(&t.control_keyword, foreground),
            tok_type_name: hex_to_color32(&t.type_name, foreground),
            tok_function: hex_to_color32(&t.function, foreground),
            tok_method: hex_to_color32(&t.method, foreground),
            tok_variable: hex_to_color32(&t.variable, foreground),
            tok_parameter: hex_to_color32(&t.parameter, foreground),
            tok_property: hex_to_color32(&t.property, foreground),
            tok_field: hex_to_color32(&t.field, foreground),
            tok_constant: hex_to_color32(&t.constant, foreground),
            tok_number: hex_to_color32(&t.number, foreground),
            tok_string: hex_to_color32(&t.string, foreground),
            tok_escape: hex_to_color32(&t.escape, foreground),
            tok_comment: hex_to_color32(&t.comment, muted_fg),
            tok_operator: hex_to_color32(&t.operator, foreground),
            tok_punctuation: hex_to_color32(&t.punctuation, foreground),
            tok_attribute: hex_to_color32(&t.attribute, foreground),
            tok_macro_name: hex_to_color32(&t.macro_name, foreground),
            tok_lifetime: hex_to_color32(&t.lifetime, foreground),
            tok_namespace: hex_to_color32(&t.namespace, foreground),
            tok_tag: hex_to_color32(&t.tag, foreground),
            tok_regex: hex_to_color32(&t.regex, foreground),
            tok_embedded: hex_to_color32(&t.embedded, foreground),
            tok_plain: hex_to_color32(&t.plain, foreground),
            editor_selection_fg: theme
                .raw_colors
                .get("editor.selectionForeground")
                .and_then(|hex| parse_hex_color(hex))
                .map(rgba_to_color32),
            semantic_colors: Arc::new(semantic_colors),
            semantic_rules: Arc::new(semantic_rules),
            semantic_enabled: theme.semantic_highlighting.unwrap_or(true),
            revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// Resolve one distinct server style. Explicit clears and style-only rules
    /// keep the lexical foreground instead of introducing a synthetic color.
    pub(crate) fn server_token_color(
        &self,
        lang: LanguageId,
        name: &str,
        modifiers: &[&str],
    ) -> Option<Color32> {
        if !self.semantic_enabled {
            return None;
        }
        if let Some(rule) = self
            .semantic_rules
            .iter()
            .find(|r| r.selector.matches(Some(language_id_str(lang)), name, modifiers))
        {
            return rule.foreground;
        }
        server_kind(name, modifiers).map(|kind| self.highlight_color(kind))
    }

    /// Returns the pre-resolved `semanticTokenColors` override for a syntax
    /// highlight `kind` in document language `lang`, if the theme defines one.
    ///
    /// `None` means no `semanticTokenColors` rule matched (including explicit
    /// `null` clears and `fontStyle`-only rules); callers should then use
    /// [`ThemePalette::highlight_color`]. This fallback has no modifiers.
    pub fn semantic_highlight_color(
        &self,
        lang: LanguageId,
        kind: HighlightKind,
    ) -> Option<Color32> {
        if !self.semantic_enabled {
            return None;
        }
        self.semantic_colors.get(&(lang, kind)).copied()
    }

    /// Maps a [`HighlightKind`] to its cached foreground color.
    pub const fn highlight_color(&self, kind: HighlightKind) -> Color32 {
        match kind {
            HighlightKind::Keyword => self.tok_keyword,
            HighlightKind::ControlKeyword => self.tok_control_keyword,
            HighlightKind::Type => self.tok_type_name,
            HighlightKind::Function => self.tok_function,
            HighlightKind::Method => self.tok_method,
            HighlightKind::Variable => self.tok_variable,
            HighlightKind::Parameter => self.tok_parameter,
            HighlightKind::Property => self.tok_property,
            HighlightKind::Field => self.tok_field,
            HighlightKind::Constant => self.tok_constant,
            HighlightKind::Number => self.tok_number,
            HighlightKind::String => self.tok_string,
            HighlightKind::Escape => self.tok_escape,
            HighlightKind::Comment => self.tok_comment,
            HighlightKind::Operator => self.tok_operator,
            HighlightKind::Punctuation => self.tok_punctuation,
            HighlightKind::Attribute => self.tok_attribute,
            HighlightKind::Macro => self.tok_macro_name,
            HighlightKind::Lifetime => self.tok_lifetime,
            HighlightKind::Namespace => self.tok_namespace,
            HighlightKind::Tag => self.tok_tag,
            HighlightKind::Regex => self.tok_regex,
            HighlightKind::Embedded => self.tok_embedded,
            HighlightKind::Plain => self.tok_plain,
        }
    }

    /// Returns the rainbow bracket color for a given nesting depth.
    pub const fn bracket_color(&self, depth: usize) -> Color32 {
        match depth % 3 {
            0 => self.bracket_pair_1,
            1 => self.bracket_pair_2,
            _ => self.bracket_pair_3,
        }
    }

    /// Returns the diagnostic color for a severity.
    pub const fn diagnostic_color(&self, sev: DiagnosticSeverity) -> Color32 {
        match sev {
            DiagnosticSeverity::Error => self.error_fg,
            DiagnosticSeverity::Warning => self.warning_fg,
            DiagnosticSeverity::Information => self.info_fg,
            DiagnosticSeverity::Hint => self.hint_fg,
        }
    }

    /// Returns the Source Control color for a file change state.
    pub const fn git_state_color(&self, state: GitFileState) -> Color32 {
        match state {
            GitFileState::Added => self.git_added,
            GitFileState::Modified
            | GitFileState::Renamed
            | GitFileState::Copied
            | GitFileState::TypeChanged => self.git_modified,
            GitFileState::Deleted => self.git_deleted,
            GitFileState::Untracked => self.git_untracked,
            GitFileState::Conflicted => self.git_conflict,
            GitFileState::Ignored => self.muted_fg,
        }
    }
}

/// Applies the palette as `egui::Visuals` so native popups, menus, inputs, and scrollbars match VS Code.
pub fn apply_egui_visuals(ctx: &Context, p: &ThemePalette) {
    let mut visuals = if p.is_dark { Visuals::dark() } else { Visuals::light() };
    visuals.override_text_color = Some(p.foreground);
    visuals.panel_fill = p.editor_bg;
    visuals.window_fill = p.side_bar_bg;
    visuals.window_stroke = Stroke::new(1.0_f32, p.border);
    visuals.window_corner_radius = CornerRadius::same(4);
    visuals.extreme_bg_color = p.input_bg;
    visuals.faint_bg_color = p.list_hover_bg;
    visuals.selection.bg_fill = p.accent;
    visuals.selection.stroke = Stroke::new(1.0_f32, p.accent_foreground);
    visuals.hyperlink_color = p.focus_border;

    visuals.widgets.noninteractive.bg_fill = p.side_bar_bg;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.foreground);

    visuals.widgets.inactive.bg_fill = p.input_bg;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.input_border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.foreground);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(2);

    visuals.widgets.hovered.bg_fill = p.list_hover_bg;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.focus_border);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.foreground);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(2);

    visuals.widgets.active.bg_fill = p.list_active_selection_bg;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.focus_border);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.list_active_selection_fg);
    visuals.widgets.active.corner_radius = CornerRadius::same(2);

    visuals.popup_shadow.color = Color32::from_black_alpha(if p.is_dark { 110 } else { 40 });
    ctx.set_visuals(visuals);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn theme_with_semantic_rules(rules: &[(&str, serde_json::Value)]) -> ColorTheme {
        let mut theme = ColorTheme::dark_modern();
        theme.raw_semantic_token_colors =
            rules.iter().map(|(selector, value)| ((*selector).to_owned(), value.clone())).collect();
        theme
    }

    #[test]
    fn server_styles_follow_modifiers_language_and_explicit_clears() {
        let theme = theme_with_semantic_rules(&[
            ("variable", json!("#112233")),
            ("variable.mutable:rust", json!({"foreground":"#FF0000"})),
            ("variable.readonly", json!(null)),
            ("*.declaration", json!("#0000FF")),
            ("*.unsafe:rust", json!("#00FF00")),
        ]);
        let palette = ThemePalette::from_theme(&theme);
        let rust = |name: &str, modifiers: &[&str]| {
            palette.server_token_color(LanguageId::Rust, name, modifiers)
        };
        assert_eq!(rust("variable", &["mutable"]), Some(Color32::RED));
        assert_eq!(rust("variable", &["readonly"]), None);
        assert_eq!(rust("function", &["declaration"]), Some(Color32::BLUE));
        assert_eq!(rust("method", &["unsafe"]), Some(Color32::GREEN));
        assert_eq!(rust("struct", &[]), Some(palette.tok_type_name));
        assert_eq!(rust("unsupportedType", &[]), None);
        assert_eq!(
            palette.server_token_color(LanguageId::Go, "variable", &["mutable"]),
            Some(Color32::from_rgb(0x11, 0x22, 0x33))
        );
        assert_eq!(
            palette.semantic_highlight_color(LanguageId::Rust, HighlightKind::Variable),
            Some(Color32::from_rgb(0x11, 0x22, 0x33))
        );
    }

    #[test]
    fn semantic_theme_preferences_and_named_customizations_survive_rebuilds() {
        let mut theme = vsr_config::load_theme_from_json(
            r##"{"name":"Test","semanticHighlighting":false,"semanticTokenColors":{"variable":"#FF0000"}}"##,
        ).unwrap();
        let before = ThemePalette::from_theme(&theme);
        assert!(!before.semantic_enabled);
        assert_eq!(
            before.semantic_highlight_color(LanguageId::Rust, HighlightKind::Variable),
            None
        );
        let settings = json!({"editor.semanticTokenColorCustomizations": {
            "enabled":false, "rules":{"variable":"#0000FF"},
            "[Test]": {"enabled":true,"rules":{"variable":"#00FF00"}}
        }});
        theme.customize(settings.as_object().unwrap());
        let after = ThemePalette::from_theme(&theme);
        assert_ne!(before.revision, after.revision);
        assert!(after.semantic_enabled);
        assert_eq!(
            after.server_token_color(LanguageId::Rust, "variable", &[]),
            Some(Color32::GREEN)
        );
        assert_eq!(
            after.semantic_highlight_color(LanguageId::Rust, HighlightKind::Variable),
            Some(Color32::GREEN)
        );
    }

    #[test]
    fn language_ids_match_vscode_identifiers() {
        assert_eq!(language_id_str(LanguageId::Rust), "rust");
        assert_eq!(language_id_str(LanguageId::Tsx), "typescriptreact");
        assert_eq!(language_id_str(LanguageId::Jsx), "javascriptreact");
        assert_eq!(language_id_str(LanguageId::Shell), "shellscript");
        assert_eq!(language_id_str(LanguageId::PlainText), "plaintext");
    }

    #[test]
    fn semantic_token_type_mapping_is_conservative() {
        assert_eq!(semantic_token_type(HighlightKind::Function), Some("function"));
        assert_eq!(semantic_token_type(HighlightKind::Variable), Some("variable"));
        // LSP has no dedicated field/constant token types; VS Code uses
        // property/variable respectively.
        assert_eq!(semantic_token_type(HighlightKind::Field), Some("property"));
        assert_eq!(semantic_token_type(HighlightKind::Constant), Some("variable"));
        assert_eq!(semantic_token_type(HighlightKind::Regex), Some("regexp"));
        // Kinds without a standard LSP token type get no semantic override.
        for kind in [
            HighlightKind::Escape,
            HighlightKind::Punctuation,
            HighlightKind::Lifetime,
            HighlightKind::Tag,
            HighlightKind::Embedded,
            HighlightKind::Plain,
        ] {
            assert_eq!(semantic_token_type(kind), None, "{kind:?} should not map");
        }
    }

    #[test]
    fn semantic_override_applied_for_matching_language_and_kind() {
        let theme = theme_with_semantic_rules(&[("variable", json!("#FF0000"))]);
        let palette = ThemePalette::from_theme(&theme);
        let red = Color32::from_rgb(0xFF, 0x00, 0x00);
        assert_eq!(
            palette.semantic_highlight_color(LanguageId::Rust, HighlightKind::Variable),
            Some(red)
        );
        assert_eq!(
            palette.semantic_highlight_color(LanguageId::Python, HighlightKind::Variable),
            Some(red),
            "wildcard-language selector matches every language"
        );
        // Other kinds keep their regular TextMate colors.
        assert_eq!(
            palette.semantic_highlight_color(LanguageId::Rust, HighlightKind::Function),
            None
        );
        assert_eq!(palette.tok_function, palette.highlight_color(HighlightKind::Function));
    }

    #[test]
    fn semantic_override_language_specific_selector() {
        let theme = theme_with_semantic_rules(&[("rust.variable", json!("#00FF00"))]);
        let palette = ThemePalette::from_theme(&theme);
        let green = Color32::from_rgb(0x00, 0xFF, 0x00);
        assert_eq!(
            palette.semantic_highlight_color(LanguageId::Rust, HighlightKind::Variable),
            Some(green)
        );
        assert_eq!(
            palette.semantic_highlight_color(LanguageId::Python, HighlightKind::Variable),
            None
        );
    }

    #[test]
    fn semantic_settings_object_foreground_is_used() {
        let theme = theme_with_semantic_rules(&[(
            "function",
            json!({ "foreground": "#123456", "fontStyle": "bold" }),
        )]);
        let palette = ThemePalette::from_theme(&theme);
        assert_eq!(
            palette.semantic_highlight_color(LanguageId::Rust, HighlightKind::Function),
            Some(Color32::from_rgb(0x12, 0x34, 0x56))
        );
    }

    #[test]
    fn semantic_clear_fontstyle_only_and_malformed_values_fall_back() {
        let theme = theme_with_semantic_rules(&[
            ("comment", json!(null)),
            ("number", json!({ "fontStyle": "italic" })),
            ("string", json!(42)),
            ("operator", json!("not-a-hex-color")),
        ]);
        let palette = ThemePalette::from_theme(&theme);
        for kind in [
            HighlightKind::Comment,
            HighlightKind::Number,
            HighlightKind::String,
            HighlightKind::Operator,
        ] {
            assert_eq!(
                palette.semantic_highlight_color(LanguageId::Rust, kind),
                None,
                "{kind:?} should fall back to TextMate coloring"
            );
        }
    }

    #[test]
    fn semantic_modifier_selectors_resolve_with_empty_modifiers() {
        // Documented limitation: HighlightSpan carries no LSP modifiers, so
        // resolution always queries with an empty modifier set.
        // A required-modifier selector (`variable.readonly`) can therefore
        // never match:
        let required = theme_with_semantic_rules(&[("variable.readonly", json!("#00FF00"))]);
        let palette = ThemePalette::from_theme(&required);
        assert_eq!(
            palette.semantic_highlight_color(LanguageId::Rust, HighlightKind::Variable),
            None
        );
        assert_eq!(
            palette.semantic_highlight_color(LanguageId::Rust, HighlightKind::Constant),
            None
        );
        // An excluded-modifier selector (`variable.!readonly`) does match,
        // because the query genuinely has no `readonly` modifier — correct
        // VS Code semantics for a modifier-less token.
        let excluded = theme_with_semantic_rules(&[("variable.!readonly", json!("#0000FF"))]);
        let palette = ThemePalette::from_theme(&excluded);
        let blue = Color32::from_rgb(0x00, 0x00, 0xFF);
        assert_eq!(
            palette.semantic_highlight_color(LanguageId::Rust, HighlightKind::Variable),
            Some(blue)
        );
        assert_eq!(
            palette.semantic_highlight_color(LanguageId::Rust, HighlightKind::Constant),
            Some(blue)
        );
    }

    #[test]
    fn builtin_themes_have_no_semantic_overrides() {
        for theme in vsr_config::builtin_themes() {
            let palette = ThemePalette::from_theme(&theme);
            for &lang in ALL_LANGUAGES {
                for &kind in ALL_HIGHLIGHT_KINDS {
                    assert_eq!(
                        palette.semantic_highlight_color(lang, kind),
                        None,
                        "builtin theme {} should not override {lang:?}/{kind:?}",
                        theme.name
                    );
                }
            }
        }
    }
}
