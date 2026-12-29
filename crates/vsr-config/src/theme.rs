use crate::jsonc::parse_jsonc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use vsr_core::{Result, VsrError};

/// Parsed RGBA color tuple (`0..=255`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
}

/// Parses CSS/VS Code hex color strings (`#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`).
#[must_use]
pub fn parse_hex_color(hex: &str) -> Option<Rgba> {
    let s = hex.trim().strip_prefix('#')?;
    if !s.is_ascii() {
        return None;
    }
    match s.len() {
        3 => {
            let r = u8::from_str_radix(&s[0..1], 16).ok()?;
            let g = u8::from_str_radix(&s[1..2], 16).ok()?;
            let b = u8::from_str_radix(&s[2..3], 16).ok()?;
            Some(Rgba::rgb(r * 17, g * 17, b * 17))
        }
        4 => {
            let r = u8::from_str_radix(&s[0..1], 16).ok()?;
            let g = u8::from_str_radix(&s[1..2], 16).ok()?;
            let b = u8::from_str_radix(&s[2..3], 16).ok()?;
            let a = u8::from_str_radix(&s[3..4], 16).ok()?;
            Some(Rgba::new(r * 17, g * 17, b * 17, a * 17))
        }
        6 => {
            let r = u8::from_str_radix(&s[0..2], 16).ok()?;
            let g = u8::from_str_radix(&s[2..4], 16).ok()?;
            let b = u8::from_str_radix(&s[4..6], 16).ok()?;
            Some(Rgba::rgb(r, g, b))
        }
        8 => {
            let r = u8::from_str_radix(&s[0..2], 16).ok()?;
            let g = u8::from_str_radix(&s[2..4], 16).ok()?;
            let b = u8::from_str_radix(&s[4..6], 16).ok()?;
            let a = u8::from_str_radix(&s[6..8], 16).ok()?;
            Some(Rgba::new(r, g, b, a))
        }
        _ => None,
    }
}

/// Base theme luminance category matching VS Code `type` / `uiTheme`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThemeKind {
    #[default]
    Dark,
    Light,
    HighContrastDark,
    HighContrastLight,
}

impl ThemeKind {
    #[must_use]
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark | Self::HighContrastDark)
    }
}

/// Resolved workbench chrome and editor colors (exact hex strings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeColors {
    // Global chrome
    pub foreground: String,
    pub border: String,
    pub focus_border: String,
    pub accent: String,
    pub accent_hover: String,
    pub accent_foreground: String,

    // Title bar & Command Center
    pub title_bar_bg: String,
    pub title_bar_fg: String,
    pub title_bar_border: String,
    pub command_center_bg: String,
    pub command_center_border: String,

    // Activity bar
    pub activity_bar_bg: String,
    pub activity_bar_fg: String,
    pub activity_bar_inactive_fg: String,
    pub activity_bar_border: String,
    pub activity_bar_active_border: String,
    pub badge_bg: String,
    pub badge_fg: String,

    // Side bar
    pub side_bar_bg: String,
    pub side_bar_fg: String,
    pub side_bar_border: String,
    pub side_bar_section_header_bg: String,
    pub list_hover_bg: String,
    pub list_active_selection_bg: String,
    pub list_active_selection_fg: String,

    // Tabs & Breadcrumbs
    pub tab_bar_bg: String,
    pub tab_active_bg: String,
    pub tab_active_fg: String,
    pub tab_active_border_top: String,
    pub tab_inactive_bg: String,
    pub tab_inactive_fg: String,
    pub tab_border: String,
    pub tab_modified_dot: String,
    pub breadcrumb_fg: String,

    // Editor
    pub editor_bg: String,
    pub editor_fg: String,
    pub editor_cursor: String,
    pub editor_selection_bg: String,
    pub editor_line_highlight_bg: String,
    pub editor_gutter_bg: String,
    pub editor_line_number_fg: String,
    pub editor_line_number_active_fg: String,
    pub editor_indent_guide: String,
    pub editor_indent_guide_active: String,
    pub editor_find_match_bg: String,
    pub editor_find_match_highlight_bg: String,
    pub editor_bracket_match_bg: String,
    pub editor_bracket_match_border: String,
    pub editor_whitespace_fg: String,
    pub bracket_pair_1: String,
    pub bracket_pair_2: String,
    pub bracket_pair_3: String,

    // Diagnostics & Git gutter
    pub error_fg: String,
    pub warning_fg: String,
    pub info_fg: String,
    pub hint_fg: String,
    pub git_added: String,
    pub git_modified: String,
    pub git_deleted: String,
    pub git_untracked: String,
    pub git_conflict: String,

    // Panel / Terminal
    pub panel_bg: String,
    pub panel_border: String,
    pub panel_title_active_fg: String,
    pub panel_title_inactive_fg: String,
    pub panel_title_active_border: String,
    pub terminal_bg: String,
    pub terminal_fg: String,
    pub terminal_cursor: String,

    // Status bar
    pub status_bar_bg: String,
    pub status_bar_fg: String,
    pub status_bar_border: String,
    pub status_bar_no_folder_bg: String,

    // Inputs & Scrollbars
    pub input_bg: String,
    pub input_fg: String,
    pub input_border: String,
    pub scrollbar_slider_bg: String,
    pub scrollbar_slider_hover_bg: String,
}

/// Parsed font style flags for a syntax token rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TokenStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
}

impl TokenStyle {
    #[must_use]
    pub const fn plain() -> Self {
        Self { bold: false, italic: false, underline: false, strikethrough: false }
    }

    #[must_use]
    pub const fn italic_only() -> Self {
        Self { bold: false, italic: true, underline: false, strikethrough: false }
    }
}

/// Parses a VS Code TextMate `fontStyle` string (e.g. `"italic bold underline"`).
#[must_use]
pub fn parse_font_style(input: &str) -> TokenStyle {
    let mut style = TokenStyle::default();
    for part in input.split_whitespace() {
        match part.to_ascii_lowercase().as_str() {
            "bold" => style.bold = true,
            "italic" => style.italic = true,
            "underline" => style.underline = true,
            "strikethrough" => style.strikethrough = true,
            _ => {}
        }
    }
    style
}

/// Normalized semantic font styles aligned with `TokenColors`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenStyles {
    pub keyword: TokenStyle,
    pub control_keyword: TokenStyle,
    pub type_name: TokenStyle,
    pub function: TokenStyle,
    pub method: TokenStyle,
    pub variable: TokenStyle,
    pub parameter: TokenStyle,
    pub property: TokenStyle,
    pub field: TokenStyle,
    pub constant: TokenStyle,
    pub number: TokenStyle,
    pub string: TokenStyle,
    pub escape: TokenStyle,
    pub comment: TokenStyle,
    pub operator: TokenStyle,
    pub punctuation: TokenStyle,
    pub attribute: TokenStyle,
    pub macro_name: TokenStyle,
    pub lifetime: TokenStyle,
    pub namespace: TokenStyle,
    pub tag: TokenStyle,
    pub regex: TokenStyle,
    pub embedded: TokenStyle,
    pub plain: TokenStyle,
}

/// Normalized semantic syntax token colors aligned with `vsr-syntax::HighlightKind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenColors {
    pub keyword: String,
    pub control_keyword: String,
    pub type_name: String,
    pub function: String,
    pub method: String,
    pub variable: String,
    pub parameter: String,
    pub property: String,
    pub field: String,
    pub constant: String,
    pub number: String,
    pub string: String,
    pub escape: String,
    pub comment: String,
    pub operator: String,
    pub punctuation: String,
    pub attribute: String,
    pub macro_name: String,
    pub lifetime: String,
    pub namespace: String,
    pub tag: String,
    pub regex: String,
    pub embedded: String,
    pub plain: String,
    #[serde(default)]
    pub styles: TokenStyles,
}

/// A raw VS Code `tokenColors` rule from a theme JSON file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenColorRule {
    pub name: Option<String>,
    pub scope: Vec<String>,
    pub foreground: Option<String>,
    pub font_style: Option<String>,
    #[serde(default)]
    pub parsed_style: TokenStyle,
}

/// Standard LSP semantic token modifier names used to disambiguate selectors.
///
/// See [`SemanticTokenSelector::parse`]. This is a documented subset, not an
/// exhaustive list of every modifier a language server may emit.
pub const KNOWN_TOKEN_MODIFIERS: &[&str] = &[
    "declaration",
    "definition",
    "readonly",
    "static",
    "abstract",
    "deprecated",
    "documentation",
    "async",
    "modification",
    "defaultLibrary",
    "mutable",
    "unsafe",
    "controlFlow",
    "constant",
    "consuming",
    "injected",
    "intraDocLink",
    "library",
    "public",
    "reference",
    "trait",
    "associated",
];

/// Parsed value of a `semanticTokenColors` entry.
///
/// Raw JSON values are preserved verbatim in
/// [`ColorTheme::raw_semantic_token_colors`]; this enum is the lenient parsed
/// view produced during resolution. Entries with malformed values (numbers,
/// booleans, arrays, objects without recognized keys) parse to `None` and are
/// ignored during resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SemanticTokenColor {
    /// Foreground color string, e.g. `"#ff0000"` or `"#ff000080"`.
    Foreground(String),
    /// Object form: `{ "foreground": "#...", "fontStyle": "bold italic" }`.
    Settings {
        foreground: Option<String>,
        #[serde(rename = "fontStyle")]
        font_style: Option<String>,
    },
    /// `null`: explicitly clears the color for the matching token.
    Clear,
}

/// Parsed semantic token selector (`tokenType[.modifier...][:language]`).
///
/// Supported deterministic subset (not full VS Code parity):
/// - `tokenType` — e.g. `variable`, `function`
/// - `tokenType.modifier` — e.g. `variable.readonly`
/// - `tokenType.!modifier` — excluded modifier, e.g. `variable.!readonly`
/// - `tokenType.modifier:languageId` — e.g. `variable.mutable:rust`, `*.readonly:rust`
/// - `languageId.tokenType...` — e.g. `java.variable`, `rust.macro`
/// - `*.tokenType...` — explicit language wildcard, e.g. `*.declaration`
/// - `*` — matches every token (language and token type wildcard)
///
/// In the legacy dotted form, after an explicit `*` language wildcard, the next segment is
/// the token type (so `*.declaration` selects token type `declaration` in any
/// language); modifier-only selectors without a token type are unsupported.
///
/// Disambiguation rule: after splitting on `.`, if the second segment is a known
/// standard modifier name (see [`KNOWN_TOKEN_MODIFIERS`], ignoring a leading `!`)
/// the first segment is the token type and the remaining segments are modifiers;
/// otherwise (with at least two segments) the first segment is the language id
/// and the second is the token type. Once language and token type are fixed, all
/// remaining segments are modifiers regardless of the known list. A leading `!`
/// on a modifier segment marks it as excluded.
///
/// Malformed selectors (empty string, empty segments such as `a..b`, a token
/// type starting with `!`, a bare `!`) parse to `None`; such raw entries are
/// preserved but never match during resolution.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SemanticTokenSelector {
    /// Language id, or `None` for any language (wildcard).
    pub language: Option<String>,
    /// Token type, or `None` for any token type (wildcard, e.g. selector `*`).
    pub token_type: Option<String>,
    /// Modifiers that must be present on the token.
    pub modifiers: Vec<String>,
    /// Modifiers that must be absent (`!modifier` in the selector).
    pub excluded_modifiers: Vec<String>,
}

impl SemanticTokenSelector {
    /// Parses a selector string; returns `None` for malformed selectors.
    #[must_use]
    pub fn parse(selector: &str) -> Option<Self> {
        let selector = selector.trim();
        let (selector, suffix) = match selector.split_once(':') {
            Some((_, "")) => return None,
            Some((_, lang)) if lang.contains(':') => return None,
            Some((head, lang)) => (head, Some(lang)),
            None => (selector, None),
        };
        if selector.is_empty() {
            return None;
        }
        let segments: Vec<&str> = selector.split('.').collect();
        if segments.iter().any(|segment| segment.is_empty()) {
            return None;
        }

        let mut language = None;
        let mut rest: &[&str] = &segments;
        if let Some(lang) = suffix {
            // A language suffix makes the leading token type unambiguous, including
            // wildcard types and server-specific modifiers outside our known list.
            language = (lang != "*").then(|| lang.to_owned());
        } else if segments[0] == "*" {
            // Explicit language wildcard; consume it. A bare `*` matches all.
            rest = &segments[1..];
            if rest.is_empty() {
                return Some(Self {
                    language: None,
                    token_type: None,
                    modifiers: Vec::new(),
                    excluded_modifiers: Vec::new(),
                });
            }
        } else if rest.len() >= 2 && is_known_modifier(rest[1].strip_prefix('!').unwrap_or(rest[1]))
        {
            // `tokenType.modifier...` (or `tokenType.!modifier...`) — the first
            // segment stays the token type.
        } else if rest.len() >= 2 {
            // `languageId.tokenType...`
            language = Some(rest[0].to_owned());
            rest = &rest[1..];
        }

        // `rest[0]` is the token type (`*` = wildcard); the rest are modifiers.
        let token_type_segment = rest[0];
        if token_type_segment.starts_with('!') {
            return None;
        }
        let token_type =
            if token_type_segment == "*" { None } else { Some(token_type_segment.to_owned()) };

        let mut modifiers = Vec::new();
        let mut excluded_modifiers = Vec::new();
        for segment in &rest[1..] {
            if let Some(negated) = segment.strip_prefix('!') {
                if negated.is_empty() {
                    return None;
                }
                excluded_modifiers.push(negated.to_owned());
            } else {
                modifiers.push((*segment).to_owned());
            }
        }

        Some(Self { language, token_type, modifiers, excluded_modifiers })
    }

    /// Specificity tuple `(language, token_type, modifier_count)`; higher wins.
    ///
    /// An exact language id beats a wildcard language, an exact token type
    /// beats a wildcard token type, and more modifier clauses beat fewer.
    #[must_use]
    pub fn specificity(&self) -> (u8, u8, usize) {
        (
            u8::from(self.language.is_some()),
            u8::from(self.token_type.is_some()),
            self.modifiers.len() + self.excluded_modifiers.len(),
        )
    }

    /// Whether this selector matches the given token description.
    ///
    /// `language` is the query language id (`None` = unknown/any language, which
    /// only wildcard-language selectors match). All required `modifiers` must be
    /// present in the query and no `excluded_modifiers` may be present.
    #[must_use]
    pub fn matches(&self, language: Option<&str>, token_type: &str, modifiers: &[&str]) -> bool {
        if let Some(expected) = &self.language {
            match language {
                Some(query) if query == expected => {}
                _ => return false,
            }
        }
        if let Some(expected) = &self.token_type {
            if expected != token_type {
                return false;
            }
        }
        if self.modifiers.iter().any(|m| !modifiers.iter().any(|q| q == m)) {
            return false;
        }
        !self.excluded_modifiers.iter().any(|m| modifiers.iter().any(|q| q == m))
    }
}

fn is_known_modifier(segment: &str) -> bool {
    KNOWN_TOKEN_MODIFIERS.contains(&segment)
}

/// Resolves the semantic token color for a token using the deterministic
/// precedence rules of [`SemanticTokenSelector`] over raw `semanticTokenColors`
/// entries (selector string → raw JSON value).
///
/// Precedence (independent of JSON map order):
/// 1. Only entries with a parseable selector and a well-formed value
///    (`SemanticTokenColor`) participate; malformed entries are skipped.
/// 2. A rule matches when its language/token type are wildcard or equal, all
///    its required modifiers are present, and none of its excluded modifiers
///    are present.
/// 3. The matching rule with the highest [`SemanticTokenSelector::specificity`]
///    wins: exact language > wildcard language, then exact token type >
///    wildcard token type, then more modifier clauses.
/// 4. Ties are broken by the lexicographically smallest selector string (the
///    map is a `BTreeMap`, so iteration order is sorted), making the result
///    fully deterministic regardless of JSON key order or `include` order.
#[must_use]
pub fn resolve_semantic_token_color(
    rules: &BTreeMap<String, Value>,
    language: Option<&str>,
    token_type: &str,
    modifiers: &[&str],
) -> Option<SemanticTokenColor> {
    let mut best: Option<((u8, u8, usize), SemanticTokenColor)> = None;
    for (selector_str, value) in rules {
        let Some(selector) = SemanticTokenSelector::parse(selector_str) else {
            continue;
        };
        if !selector.matches(language, token_type, modifiers) {
            continue;
        }
        let Some(color) = parse_semantic_token_color_value(value) else {
            continue;
        };
        let specificity = selector.specificity();
        let is_better = best.as_ref().is_none_or(|(best_spec, _)| specificity > *best_spec);
        if is_better {
            best = Some((specificity, color));
        }
    }
    best.map(|(_, color)| color)
}

/// Parse a raw rule once when compiling a palette for the editor.
#[must_use]
pub fn parse_semantic_token_color_value(value: &Value) -> Option<SemanticTokenColor> {
    match value {
        Value::String(color) => Some(SemanticTokenColor::Foreground(color.clone())),
        Value::Null => Some(SemanticTokenColor::Clear),
        Value::Object(map) => {
            let foreground = map.get("foreground").and_then(Value::as_str).map(str::to_owned);
            let font_style = map.get("fontStyle").and_then(Value::as_str).map(str::to_owned);
            if map.is_empty() || foreground.is_some() || font_style.is_some() {
                Some(SemanticTokenColor::Settings { foreground, font_style })
            } else {
                // Object without recognized keys: malformed, ignored.
                None
            }
        }
        // Numbers, booleans, arrays: malformed, ignored.
        _ => None,
    }
}

/// A complete VS Code-compatible color theme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorTheme {
    pub id: String,
    pub name: String,
    pub kind: ThemeKind,
    pub colors: ThemeColors,
    pub token_colors: TokenColors,
    pub raw_colors: BTreeMap<String, String>,
    pub raw_token_rules: Vec<TokenColorRule>,
    /// Raw `semanticTokenColors` entries keyed by their selector string,
    /// preserved exactly as written (including malformed values). Entries from
    /// `include`d base themes are merged in; a child theme overrides the same
    /// selector key. Cross-selector precedence is resolved deterministically by
    /// [`resolve_semantic_token_color`], so a base theme's more specific rule
    /// still beats a child theme's less specific rule.
    #[serde(default)]
    pub raw_semantic_token_colors: BTreeMap<String, Value>,
    /// Optional theme preference used by editor.semanticHighlighting.enabled.
    #[serde(default)]
    pub semantic_highlighting: Option<bool>,
}

impl ColorTheme {
    /// Apply global workbench colors, then the active theme's named overrides.
    pub fn customize(&mut self, settings: &serde_json::Map<String, Value>) {
        let selector = format!("[{}]", self.name);
        if let Some(colors) =
            settings.get("editor.semanticTokenColorCustomizations").and_then(Value::as_object)
        {
            for layer in [Some(colors), colors.get(&selector).and_then(Value::as_object)]
                .into_iter()
                .flatten()
            {
                if let Some(enabled) = layer.get("enabled").and_then(Value::as_bool) {
                    self.semantic_highlighting = Some(enabled);
                }
                if let Some(rules) = layer.get("rules").and_then(Value::as_object) {
                    self.raw_semantic_token_colors
                        .extend(rules.iter().map(|(k, v)| (k.clone(), v.clone())));
                }
            }
        }
        let Some(colors) = settings.get("workbench.colorCustomizations").and_then(Value::as_object)
        else {
            return;
        };
        for entries in
            [Some(colors), colors.get(&selector).and_then(Value::as_object)].into_iter().flatten()
        {
            for (key, value) in entries {
                let Some(hex) = value.as_str().filter(|v| parse_hex_color(v).is_some()) else {
                    continue;
                };
                self.raw_colors.insert(key.clone(), hex.to_owned());
                apply_vscode_color(&mut self.colors, key, hex);
            }
        }
    }

    /// Default Dark Modern (VS Code's current default theme).
    #[must_use]
    pub fn dark_modern() -> Self {
        let colors = ThemeColors {
            foreground: "#CCCCCC".to_owned(),
            border: "#2B2B2B".to_owned(),
            focus_border: "#0078D4".to_owned(),
            accent: "#0078D4".to_owned(),
            accent_hover: "#026EC1".to_owned(),
            accent_foreground: "#FFFFFF".to_owned(),

            title_bar_bg: "#181818".to_owned(),
            title_bar_fg: "#CCCCCC".to_owned(),
            title_bar_border: "#2B2B2B".to_owned(),
            command_center_bg: "#242424".to_owned(),
            command_center_border: "#3C3C3C".to_owned(),

            activity_bar_bg: "#181818".to_owned(),
            activity_bar_fg: "#D7D7D7".to_owned(),
            activity_bar_inactive_fg: "#868686".to_owned(),
            activity_bar_border: "#2B2B2B".to_owned(),
            activity_bar_active_border: "#0078D4".to_owned(),
            badge_bg: "#0078D4".to_owned(),
            badge_fg: "#FFFFFF".to_owned(),

            side_bar_bg: "#181818".to_owned(),
            side_bar_fg: "#CCCCCC".to_owned(),
            side_bar_border: "#2B2B2B".to_owned(),
            side_bar_section_header_bg: "#181818".to_owned(),
            list_hover_bg: "#2A2D2E".to_owned(),
            list_active_selection_bg: "#04395E".to_owned(),
            list_active_selection_fg: "#FFFFFF".to_owned(),

            tab_bar_bg: "#181818".to_owned(),
            tab_active_bg: "#1F1F1F".to_owned(),
            tab_active_fg: "#FFFFFF".to_owned(),
            tab_active_border_top: "#0078D4".to_owned(),
            tab_inactive_bg: "#181818".to_owned(),
            tab_inactive_fg: "#9D9D9D".to_owned(),
            tab_border: "#2B2B2B".to_owned(),
            tab_modified_dot: "#FFFFFF".to_owned(),
            breadcrumb_fg: "#A0A0A0".to_owned(),

            editor_bg: "#1F1F1F".to_owned(),
            editor_fg: "#CCCCCC".to_owned(),
            editor_cursor: "#AEAFAD".to_owned(),
            editor_selection_bg: "#264F78".to_owned(),
            editor_line_highlight_bg: "#2A2D2E".to_owned(),
            editor_gutter_bg: "#1F1F1F".to_owned(),
            editor_line_number_fg: "#6E7681".to_owned(),
            editor_line_number_active_fg: "#CCCCCC".to_owned(),
            editor_indent_guide: "#404040".to_owned(),
            editor_indent_guide_active: "#707070".to_owned(),
            editor_find_match_bg: "#9E6A03".to_owned(),
            editor_find_match_highlight_bg: "#EA5C0055".to_owned(),
            editor_bracket_match_bg: "#0064001A".to_owned(),
            editor_bracket_match_border: "#888888".to_owned(),
            editor_whitespace_fg: "#404040".to_owned(),
            bracket_pair_1: "#FFD700".to_owned(),
            bracket_pair_2: "#DA70D6".to_owned(),
            bracket_pair_3: "#179FFF".to_owned(),

            error_fg: "#F85149".to_owned(),
            warning_fg: "#CCA700".to_owned(),
            info_fg: "#3794FF".to_owned(),
            hint_fg: "#EEEEEEB3".to_owned(),
            git_added: "#2EA043".to_owned(),
            git_modified: "#0078D4".to_owned(),
            git_deleted: "#F85149".to_owned(),
            git_untracked: "#73C991".to_owned(),
            git_conflict: "#E4676B".to_owned(),

            panel_bg: "#181818".to_owned(),
            panel_border: "#2B2B2B".to_owned(),
            panel_title_active_fg: "#CCCCCC".to_owned(),
            panel_title_inactive_fg: "#9D9D9D".to_owned(),
            panel_title_active_border: "#0078D4".to_owned(),
            terminal_bg: "#181818".to_owned(),
            terminal_fg: "#CCCCCC".to_owned(),
            terminal_cursor: "#CCCCCC".to_owned(),

            status_bar_bg: "#181818".to_owned(),
            status_bar_fg: "#CCCCCC".to_owned(),
            status_bar_border: "#2B2B2B".to_owned(),
            status_bar_no_folder_bg: "#1F1F1F".to_owned(),

            input_bg: "#313131".to_owned(),
            input_fg: "#CCCCCC".to_owned(),
            input_border: "#3C3C3C".to_owned(),
            scrollbar_slider_bg: "#79797966".to_owned(),
            scrollbar_slider_hover_bg: "#646464B3".to_owned(),
        };

        Self {
            id: "dark-modern".to_owned(),
            name: "Default Dark Modern".to_owned(),
            kind: ThemeKind::Dark,
            token_colors: dark_plus_tokens(),
            raw_colors: build_raw_colors(&colors),
            colors,
            raw_token_rules: Vec::new(),
            raw_semantic_token_colors: BTreeMap::new(),
            semantic_highlighting: None,
        }
    }

    /// Classic VS Code Dark+ theme.
    #[must_use]
    pub fn dark_plus() -> Self {
        let colors = ThemeColors {
            foreground: "#CCCCCC".to_owned(),
            border: "#333333".to_owned(),
            focus_border: "#007FD4".to_owned(),
            accent: "#007ACC".to_owned(),
            accent_hover: "#1177BB".to_owned(),
            accent_foreground: "#FFFFFF".to_owned(),

            title_bar_bg: "#3C3C3C".to_owned(),
            title_bar_fg: "#CCCCCC".to_owned(),
            title_bar_border: "#333333".to_owned(),
            command_center_bg: "#454545".to_owned(),
            command_center_border: "#5A5A5A".to_owned(),

            activity_bar_bg: "#333333".to_owned(),
            activity_bar_fg: "#FFFFFF".to_owned(),
            activity_bar_inactive_fg: "#FFFFFF66".to_owned(),
            activity_bar_border: "#333333".to_owned(),
            activity_bar_active_border: "#FFFFFF".to_owned(),
            badge_bg: "#007ACC".to_owned(),
            badge_fg: "#FFFFFF".to_owned(),

            side_bar_bg: "#252526".to_owned(),
            side_bar_fg: "#CCCCCC".to_owned(),
            side_bar_border: "#333333".to_owned(),
            side_bar_section_header_bg: "#252526".to_owned(),
            list_hover_bg: "#2A2D2E".to_owned(),
            list_active_selection_bg: "#04395E".to_owned(),
            list_active_selection_fg: "#FFFFFF".to_owned(),

            tab_bar_bg: "#252526".to_owned(),
            tab_active_bg: "#1E1E1E".to_owned(),
            tab_active_fg: "#FFFFFF".to_owned(),
            tab_active_border_top: "#007ACC".to_owned(),
            tab_inactive_bg: "#2D2D2D".to_owned(),
            tab_inactive_fg: "#FFFFFF80".to_owned(),
            tab_border: "#252526".to_owned(),
            tab_modified_dot: "#FFFFFF".to_owned(),
            breadcrumb_fg: "#A0A0A0".to_owned(),

            editor_bg: "#1E1E1E".to_owned(),
            editor_fg: "#D4D4D4".to_owned(),
            editor_cursor: "#AEAFAD".to_owned(),
            editor_selection_bg: "#264F78".to_owned(),
            editor_line_highlight_bg: "#2A2D2E".to_owned(),
            editor_gutter_bg: "#1E1E1E".to_owned(),
            editor_line_number_fg: "#858585".to_owned(),
            editor_line_number_active_fg: "#C6C6C6".to_owned(),
            editor_indent_guide: "#404040".to_owned(),
            editor_indent_guide_active: "#707070".to_owned(),
            editor_find_match_bg: "#515C6A".to_owned(),
            editor_find_match_highlight_bg: "#EA5C0055".to_owned(),
            editor_bracket_match_bg: "#0064001A".to_owned(),
            editor_bracket_match_border: "#888888".to_owned(),
            editor_whitespace_fg: "#404040".to_owned(),
            bracket_pair_1: "#FFD700".to_owned(),
            bracket_pair_2: "#DA70D6".to_owned(),
            bracket_pair_3: "#179FFF".to_owned(),

            error_fg: "#F48771".to_owned(),
            warning_fg: "#CCA700".to_owned(),
            info_fg: "#75BEFF".to_owned(),
            hint_fg: "#EEEEEEB3".to_owned(),
            git_added: "#487E02".to_owned(),
            git_modified: "#1B81A8".to_owned(),
            git_deleted: "#F14C4C".to_owned(),
            git_untracked: "#73C991".to_owned(),
            git_conflict: "#E4676B".to_owned(),

            panel_bg: "#1E1E1E".to_owned(),
            panel_border: "#80808059".to_owned(),
            panel_title_active_fg: "#E7E7E7".to_owned(),
            panel_title_inactive_fg: "#E7E7E799".to_owned(),
            panel_title_active_border: "#E7E7E7".to_owned(),
            terminal_bg: "#1E1E1E".to_owned(),
            terminal_fg: "#CCCCCC".to_owned(),
            terminal_cursor: "#CCCCCC".to_owned(),

            status_bar_bg: "#007ACC".to_owned(),
            status_bar_fg: "#FFFFFF".to_owned(),
            status_bar_border: "#007ACC".to_owned(),
            status_bar_no_folder_bg: "#68217A".to_owned(),

            input_bg: "#3C3C3C".to_owned(),
            input_fg: "#CCCCCC".to_owned(),
            input_border: "#3C3C3C".to_owned(),
            scrollbar_slider_bg: "#79797966".to_owned(),
            scrollbar_slider_hover_bg: "#646464B3".to_owned(),
        };

        Self {
            id: "dark-plus".to_owned(),
            name: "Default Dark+".to_owned(),
            kind: ThemeKind::Dark,
            token_colors: dark_plus_tokens(),
            raw_colors: build_raw_colors(&colors),
            colors,
            raw_token_rules: Vec::new(),
            raw_semantic_token_colors: BTreeMap::new(),
            semantic_highlighting: None,
        }
    }

    /// VS Code Light Modern theme.
    #[must_use]
    pub fn light_modern() -> Self {
        let colors = ThemeColors {
            foreground: "#3B3B3B".to_owned(),
            border: "#E5E5E5".to_owned(),
            focus_border: "#005FB8".to_owned(),
            accent: "#005FB8".to_owned(),
            accent_hover: "#0258A8".to_owned(),
            accent_foreground: "#FFFFFF".to_owned(),

            title_bar_bg: "#F8F8F8".to_owned(),
            title_bar_fg: "#1E1E1E".to_owned(),
            title_bar_border: "#E5E5E5".to_owned(),
            command_center_bg: "#F0F0F0".to_owned(),
            command_center_border: "#CECECE".to_owned(),

            activity_bar_bg: "#F8F8F8".to_owned(),
            activity_bar_fg: "#1F1F1F".to_owned(),
            activity_bar_inactive_fg: "#616161".to_owned(),
            activity_bar_border: "#E5E5E5".to_owned(),
            activity_bar_active_border: "#005FB8".to_owned(),
            badge_bg: "#005FB8".to_owned(),
            badge_fg: "#FFFFFF".to_owned(),

            side_bar_bg: "#F8F8F8".to_owned(),
            side_bar_fg: "#3B3B3B".to_owned(),
            side_bar_border: "#E5E5E5".to_owned(),
            side_bar_section_header_bg: "#F8F8F8".to_owned(),
            list_hover_bg: "#F2F2F2".to_owned(),
            list_active_selection_bg: "#E8E8E8".to_owned(),
            list_active_selection_fg: "#000000".to_owned(),

            tab_bar_bg: "#F8F8F8".to_owned(),
            tab_active_bg: "#FFFFFF".to_owned(),
            tab_active_fg: "#3B3B3B".to_owned(),
            tab_active_border_top: "#005FB8".to_owned(),
            tab_inactive_bg: "#F8F8F8".to_owned(),
            tab_inactive_fg: "#868686".to_owned(),
            tab_border: "#E5E5E5".to_owned(),
            tab_modified_dot: "#005FB8".to_owned(),
            breadcrumb_fg: "#616161".to_owned(),

            editor_bg: "#FFFFFF".to_owned(),
            editor_fg: "#3B3B3B".to_owned(),
            editor_cursor: "#000000".to_owned(),
            editor_selection_bg: "#ADD6FF".to_owned(),
            editor_line_highlight_bg: "#F3F3F3".to_owned(),
            editor_gutter_bg: "#FFFFFF".to_owned(),
            editor_line_number_fg: "#6E7681".to_owned(),
            editor_line_number_active_fg: "#171184".to_owned(),
            editor_indent_guide: "#D3D3D3".to_owned(),
            editor_indent_guide_active: "#939393".to_owned(),
            editor_find_match_bg: "#A8AC94".to_owned(),
            editor_find_match_highlight_bg: "#EA5C0055".to_owned(),
            editor_bracket_match_bg: "#0064001A".to_owned(),
            editor_bracket_match_border: "#B9B9B9".to_owned(),
            editor_whitespace_fg: "#D3D3D3".to_owned(),
            bracket_pair_1: "#0431FA".to_owned(),
            bracket_pair_2: "#319331".to_owned(),
            bracket_pair_3: "#7B3814".to_owned(),

            error_fg: "#E51400".to_owned(),
            warning_fg: "#BF8803".to_owned(),
            info_fg: "#1A85FF".to_owned(),
            hint_fg: "#6C6C6C".to_owned(),
            git_added: "#2EA043".to_owned(),
            git_modified: "#005FB8".to_owned(),
            git_deleted: "#E51400".to_owned(),
            git_untracked: "#007100".to_owned(),
            git_conflict: "#AD0707".to_owned(),

            panel_bg: "#F8F8F8".to_owned(),
            panel_border: "#E5E5E5".to_owned(),
            panel_title_active_fg: "#3B3B3B".to_owned(),
            panel_title_inactive_fg: "#868686".to_owned(),
            panel_title_active_border: "#005FB8".to_owned(),
            terminal_bg: "#FFFFFF".to_owned(),
            terminal_fg: "#3B3B3B".to_owned(),
            terminal_cursor: "#000000".to_owned(),

            status_bar_bg: "#F8F8F8".to_owned(),
            status_bar_fg: "#3B3B3B".to_owned(),
            status_bar_border: "#E5E5E5".to_owned(),
            status_bar_no_folder_bg: "#F8F8F8".to_owned(),

            input_bg: "#FFFFFF".to_owned(),
            input_fg: "#3B3B3B".to_owned(),
            input_border: "#CECECE".to_owned(),
            scrollbar_slider_bg: "#64646466".to_owned(),
            scrollbar_slider_hover_bg: "#646464B3".to_owned(),
        };

        let token_colors = TokenColors {
            keyword: "#0000FF".to_owned(),
            control_keyword: "#AF00DB".to_owned(),
            type_name: "#267F99".to_owned(),
            function: "#795E26".to_owned(),
            method: "#795E26".to_owned(),
            variable: "#001080".to_owned(),
            parameter: "#001080".to_owned(),
            property: "#001080".to_owned(),
            field: "#001080".to_owned(),
            constant: "#0070C1".to_owned(),
            number: "#098658".to_owned(),
            string: "#A31515".to_owned(),
            escape: "#EE0000".to_owned(),
            comment: "#008000".to_owned(),
            operator: "#000000".to_owned(),
            punctuation: "#3B3B3B".to_owned(),
            attribute: "#267F99".to_owned(),
            macro_name: "#795E26".to_owned(),
            lifetime: "#0000FF".to_owned(),
            namespace: "#267F99".to_owned(),
            tag: "#800000".to_owned(),
            regex: "#811F3F".to_owned(),
            embedded: "#0000FF".to_owned(),
            plain: "#000000".to_owned(),
            styles: TokenStyles { comment: TokenStyle::italic_only(), ..TokenStyles::default() },
        };

        Self {
            id: "light-modern".to_owned(),
            name: "Default Light Modern".to_owned(),
            kind: ThemeKind::Light,
            token_colors,
            raw_colors: build_raw_colors(&colors),
            colors,
            raw_token_rules: Vec::new(),
            raw_semantic_token_colors: BTreeMap::new(),
            semantic_highlighting: None,
        }
    }

    /// VS Code High Contrast Dark theme.
    #[must_use]
    pub fn high_contrast_dark() -> Self {
        let colors = ThemeColors {
            foreground: "#FFFFFF".to_owned(),
            border: "#6FC3DF".to_owned(),
            focus_border: "#F38518".to_owned(),
            accent: "#6FC3DF".to_owned(),
            accent_hover: "#9CDCF0".to_owned(),
            accent_foreground: "#000000".to_owned(),

            title_bar_bg: "#000000".to_owned(),
            title_bar_fg: "#FFFFFF".to_owned(),
            title_bar_border: "#6FC3DF".to_owned(),
            command_center_bg: "#000000".to_owned(),
            command_center_border: "#6FC3DF".to_owned(),

            activity_bar_bg: "#000000".to_owned(),
            activity_bar_fg: "#FFFFFF".to_owned(),
            activity_bar_inactive_fg: "#FFFFFF".to_owned(),
            activity_bar_border: "#6FC3DF".to_owned(),
            activity_bar_active_border: "#F38518".to_owned(),
            badge_bg: "#000000".to_owned(),
            badge_fg: "#FFFFFF".to_owned(),

            side_bar_bg: "#000000".to_owned(),
            side_bar_fg: "#FFFFFF".to_owned(),
            side_bar_border: "#6FC3DF".to_owned(),
            side_bar_section_header_bg: "#000000".to_owned(),
            list_hover_bg: "#000000".to_owned(),
            list_active_selection_bg: "#000000".to_owned(),
            list_active_selection_fg: "#FFFFFF".to_owned(),

            tab_bar_bg: "#000000".to_owned(),
            tab_active_bg: "#000000".to_owned(),
            tab_active_fg: "#FFFFFF".to_owned(),
            tab_active_border_top: "#F38518".to_owned(),
            tab_inactive_bg: "#000000".to_owned(),
            tab_inactive_fg: "#FFFFFF".to_owned(),
            tab_border: "#6FC3DF".to_owned(),
            tab_modified_dot: "#F38518".to_owned(),
            breadcrumb_fg: "#FFFFFF".to_owned(),

            editor_bg: "#000000".to_owned(),
            editor_fg: "#FFFFFF".to_owned(),
            editor_cursor: "#FFFFFF".to_owned(),
            editor_selection_bg: "#FFFFFF".to_owned(),
            editor_line_highlight_bg: "#000000".to_owned(),
            editor_gutter_bg: "#000000".to_owned(),
            editor_line_number_fg: "#FFFFFF".to_owned(),
            editor_line_number_active_fg: "#F38518".to_owned(),
            editor_indent_guide: "#6FC3DF".to_owned(),
            editor_indent_guide_active: "#F38518".to_owned(),
            editor_find_match_bg: "#000000".to_owned(),
            editor_find_match_highlight_bg: "#F3851880".to_owned(),
            editor_bracket_match_bg: "#000000".to_owned(),
            editor_bracket_match_border: "#00FF00".to_owned(),
            editor_whitespace_fg: "#7C7C7C".to_owned(),
            bracket_pair_1: "#FFD700".to_owned(),
            bracket_pair_2: "#DA70D6".to_owned(),
            bracket_pair_3: "#87CEFA".to_owned(),

            error_fg: "#F48771".to_owned(),
            warning_fg: "#FFD370".to_owned(),
            info_fg: "#6FC3DF".to_owned(),
            hint_fg: "#FFFFFF".to_owned(),
            git_added: "#4EBA6F".to_owned(),
            git_modified: "#6FC3DF".to_owned(),
            git_deleted: "#F48771".to_owned(),
            git_untracked: "#73C991".to_owned(),
            git_conflict: "#F48771".to_owned(),

            panel_bg: "#000000".to_owned(),
            panel_border: "#6FC3DF".to_owned(),
            panel_title_active_fg: "#FFFFFF".to_owned(),
            panel_title_inactive_fg: "#FFFFFF99".to_owned(),
            panel_title_active_border: "#F38518".to_owned(),
            terminal_bg: "#000000".to_owned(),
            terminal_fg: "#FFFFFF".to_owned(),
            terminal_cursor: "#FFFFFF".to_owned(),

            status_bar_bg: "#000000".to_owned(),
            status_bar_fg: "#FFFFFF".to_owned(),
            status_bar_border: "#6FC3DF".to_owned(),
            status_bar_no_folder_bg: "#000000".to_owned(),

            input_bg: "#000000".to_owned(),
            input_fg: "#FFFFFF".to_owned(),
            input_border: "#6FC3DF".to_owned(),
            scrollbar_slider_bg: "#6FC3DF99".to_owned(),
            scrollbar_slider_hover_bg: "#6FC3DF".to_owned(),
        };

        let token_colors = TokenColors {
            keyword: "#569CD6".to_owned(),
            control_keyword: "#C586C0".to_owned(),
            type_name: "#4EC9B0".to_owned(),
            function: "#DCDCAA".to_owned(),
            method: "#DCDCAA".to_owned(),
            variable: "#9CDCFE".to_owned(),
            parameter: "#9CDCFE".to_owned(),
            property: "#9CDCFE".to_owned(),
            field: "#9CDCFE".to_owned(),
            constant: "#4FC1FF".to_owned(),
            number: "#B5CEA8".to_owned(),
            string: "#CE9178".to_owned(),
            escape: "#D7BA7D".to_owned(),
            comment: "#7CA668".to_owned(),
            operator: "#D4D4D4".to_owned(),
            punctuation: "#FFFFFF".to_owned(),
            attribute: "#4EC9B0".to_owned(),
            macro_name: "#569CD6".to_owned(),
            lifetime: "#569CD6".to_owned(),
            namespace: "#4EC9B0".to_owned(),
            tag: "#569CD6".to_owned(),
            regex: "#D16969".to_owned(),
            embedded: "#569CD6".to_owned(),
            plain: "#FFFFFF".to_owned(),
            styles: TokenStyles { comment: TokenStyle::italic_only(), ..TokenStyles::default() },
        };

        Self {
            id: "hc-black".to_owned(),
            name: "Default High Contrast Dark".to_owned(),
            kind: ThemeKind::HighContrastDark,
            token_colors,
            raw_colors: build_raw_colors(&colors),
            colors,
            raw_token_rules: Vec::new(),
            raw_semantic_token_colors: BTreeMap::new(),
            semantic_highlighting: None,
        }
    }

    /// Looks up a raw VS Code color key (e.g. `"editor.background"`).
    #[must_use]
    pub fn raw_color(&self, key: &str) -> Option<&str> {
        self.raw_colors.get(key).map(String::as_str)
    }

    /// Parses a hex color string from this theme into [`Rgba`].
    #[must_use]
    pub fn rgba(hex: &str) -> Rgba {
        parse_hex_color(hex).unwrap_or(Rgba::rgb(204, 204, 204))
    }

    /// Resolves the semantic token color for a token described by its language
    /// id (`None` = unknown/any), token type, and modifiers, using
    /// [`resolve_semantic_token_color`] over [`ColorTheme::raw_semantic_token_colors`].
    #[must_use]
    pub fn semantic_token_color(
        &self,
        language: Option<&str>,
        token_type: &str,
        modifiers: &[&str],
    ) -> Option<SemanticTokenColor> {
        resolve_semantic_token_color(
            &self.raw_semantic_token_colors,
            language,
            token_type,
            modifiers,
        )
    }
}

fn dark_plus_tokens() -> TokenColors {
    TokenColors {
        keyword: "#569CD6".to_owned(),
        control_keyword: "#C586C0".to_owned(),
        type_name: "#4EC9B0".to_owned(),
        function: "#DCDCAA".to_owned(),
        method: "#DCDCAA".to_owned(),
        variable: "#9CDCFE".to_owned(),
        parameter: "#9CDCFE".to_owned(),
        property: "#9CDCFE".to_owned(),
        field: "#9CDCFE".to_owned(),
        constant: "#4FC1FF".to_owned(),
        number: "#B5CEA8".to_owned(),
        string: "#CE9178".to_owned(),
        escape: "#D7BA7D".to_owned(),
        comment: "#6A9955".to_owned(),
        operator: "#D4D4D4".to_owned(),
        punctuation: "#D4D4D4".to_owned(),
        attribute: "#9CDCFE".to_owned(),
        macro_name: "#569CD6".to_owned(),
        lifetime: "#569CD6".to_owned(),
        namespace: "#4EC9B0".to_owned(),
        tag: "#569CD6".to_owned(),
        regex: "#D16969".to_owned(),
        embedded: "#569CD6".to_owned(),
        plain: "#D4D4D4".to_owned(),
        styles: TokenStyles { comment: TokenStyle::italic_only(), ..TokenStyles::default() },
    }
}

fn build_raw_colors(c: &ThemeColors) -> BTreeMap<String, String> {
    let entries = [
        ("foreground", &c.foreground),
        ("focusBorder", &c.focus_border),
        ("titleBar.activeBackground", &c.title_bar_bg),
        ("titleBar.activeForeground", &c.title_bar_fg),
        ("titleBar.border", &c.title_bar_border),
        ("commandCenter.background", &c.command_center_bg),
        ("commandCenter.border", &c.command_center_border),
        ("activityBar.background", &c.activity_bar_bg),
        ("activityBar.foreground", &c.activity_bar_fg),
        ("activityBar.inactiveForeground", &c.activity_bar_inactive_fg),
        ("activityBar.border", &c.activity_bar_border),
        ("activityBar.activeBorder", &c.activity_bar_active_border),
        ("activityBarBadge.background", &c.badge_bg),
        ("activityBarBadge.foreground", &c.badge_fg),
        ("sideBar.background", &c.side_bar_bg),
        ("sideBar.foreground", &c.side_bar_fg),
        ("sideBar.border", &c.side_bar_border),
        ("sideBarSectionHeader.background", &c.side_bar_section_header_bg),
        ("editorGroupHeader.tabsBackground", &c.tab_bar_bg),
        ("tab.activeBackground", &c.tab_active_bg),
        ("tab.activeForeground", &c.tab_active_fg),
        ("tab.activeBorderTop", &c.tab_active_border_top),
        ("tab.inactiveBackground", &c.tab_inactive_bg),
        ("tab.inactiveForeground", &c.tab_inactive_fg),
        ("tab.border", &c.tab_border),
        ("editor.background", &c.editor_bg),
        ("editor.foreground", &c.editor_fg),
        ("editorCursor.foreground", &c.editor_cursor),
        ("editor.selectionBackground", &c.editor_selection_bg),
        ("editor.lineHighlightBackground", &c.editor_line_highlight_bg),
        ("editorHint.foreground", &c.hint_fg),
        ("editorBracketHighlight.foreground1", &c.bracket_pair_1),
        ("editorBracketHighlight.foreground2", &c.bracket_pair_2),
        ("editorBracketHighlight.foreground3", &c.bracket_pair_3),
        ("editorLineNumber.foreground", &c.editor_line_number_fg),
        ("editorLineNumber.activeForeground", &c.editor_line_number_active_fg),
        ("panel.background", &c.panel_bg),
        ("panel.border", &c.panel_border),
        ("panelTitle.activeForeground", &c.panel_title_active_fg),
        ("panelTitle.inactiveForeground", &c.panel_title_inactive_fg),
        ("panelTitle.activeBorder", &c.panel_title_active_border),
        ("terminal.background", &c.terminal_bg),
        ("terminal.foreground", &c.terminal_fg),
        ("statusBar.background", &c.status_bar_bg),
        ("statusBar.foreground", &c.status_bar_fg),
        ("statusBar.border", &c.status_bar_border),
        ("input.background", &c.input_bg),
        ("input.foreground", &c.input_fg),
        ("input.border", &c.input_border),
        ("scrollbarSlider.background", &c.scrollbar_slider_bg),
        ("scrollbarSlider.hoverBackground", &c.scrollbar_slider_hover_bg),
    ];
    entries.into_iter().map(|(k, v)| (k.to_owned(), v.clone())).collect()
}

mod palettes;

/// Returns all built-in VS Code-compatible themes.
#[must_use]
pub fn builtin_themes() -> Vec<ColorTheme> {
    let mut themes = vec![
        ColorTheme::dark_modern(),
        ColorTheme::dark_plus(),
        ColorTheme::light_modern(),
        ColorTheme::high_contrast_dark(),
    ];
    themes.extend(palettes::PALETTES.iter().map(palettes::Palette::theme));
    themes
}

/// Finds a built-in theme by display name or ID (case-insensitive), falling back to Dark Modern.
#[must_use]
pub fn find_theme(name_or_id: &str) -> ColorTheme {
    let needle = name_or_id.trim().to_ascii_lowercase();
    builtin_themes()
        .into_iter()
        .find(|t| t.name.to_ascii_lowercase() == needle || t.id.to_ascii_lowercase() == needle)
        .unwrap_or_else(ColorTheme::dark_modern)
}

#[derive(Debug, Deserialize)]
struct RawVsCodeTheme {
    #[serde(default)]
    name: Option<String>,
    #[serde(rename = "type", default)]
    theme_type: Option<String>,
    #[serde(default)]
    include: Option<String>,
    #[serde(default)]
    colors: BTreeMap<String, String>,
    #[serde(rename = "tokenColors", default)]
    token_colors: Vec<RawTokenColor>,
    #[serde(rename = "semanticTokenColors", default)]
    semantic_token_colors: Option<BTreeMap<String, Value>>,
    #[serde(rename = "semanticHighlighting", default)]
    semantic_highlighting: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct RawTokenColor {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    scope: Option<RawScope>,
    #[serde(default)]
    settings: RawTokenSettings,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawScope {
    Single(String),
    List(Vec<String>),
}

#[derive(Debug, Default, Deserialize)]
struct RawTokenSettings {
    #[serde(default)]
    foreground: Option<String>,
    #[serde(rename = "fontStyle", default)]
    font_style: Option<String>,
}

/// Loads a real VS Code theme JSON/JSONC file string, parsing `colors` and `tokenColors`.
///
/// `include` chains require a file path for relative resolution, so use
/// [`load_theme_from_file`] when loading a theme with an `include` property.
pub fn load_theme_from_json(json: &str) -> Result<ColorTheme> {
    let raw: RawVsCodeTheme = parse_jsonc(json)?;
    if raw.include.is_some() {
        return Err(VsrError::Config(
            "Theme include requires file-based loading; use load_theme_from_file".to_owned(),
        ));
    }

    let mut theme = builtin_theme_for_kind(theme_kind_from_type(raw.theme_type.as_deref()));
    apply_raw_theme(&mut theme, raw);
    Ok(theme)
}

// Match the standalone theme import limit, shared across all included files.
const MAX_THEME_BYTES: u64 = 4 * 1024 * 1024;
const MAX_THEME_FILES: usize = 16;

/// Loads a user-selected theme JSON/JSONC file from disk.
pub fn load_theme_from_file(path: &Path) -> Result<ColorTheme> {
    load_theme_chain(path.to_owned(), None)
}

/// Resolve both the manifest entry and its includes inside the same extension.
pub fn load_extension_theme(extension: &Path, entry: &Path) -> Result<ColorTheme> {
    let root = extension.canonicalize().map_err(|e| VsrError::io_path(extension, e))?;
    if !root.is_dir() {
        return Err(VsrError::Config("Expected an extension directory".into()));
    }
    let path = extension_theme_path(&root, &root, entry)?;
    load_theme_chain(path, Some(&root))
}

fn extension_theme_path(root: &Path, parent: &Path, relative: &Path) -> Result<PathBuf> {
    use std::path::Component;

    let mut path = parent.to_owned();
    for component in relative.components() {
        match component {
            Component::CurDir => continue,
            Component::ParentDir if path != root => {
                path.pop();
            }
            Component::Normal(name) if !name.to_string_lossy().contains(':') => {
                path.push(name);
                let meta = path.symlink_metadata().map_err(|e| VsrError::io_path(&path, e))?;
                if !meta.is_dir() && !meta.is_file() {
                    return Err(VsrError::Config(
                        "Expected a regular theme file or directory".into(),
                    ));
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x400 != 0 {
                        return Err(VsrError::Config(
                            "Theme paths cannot use reparse points".into(),
                        ));
                    }
                }
            }
            _ => {
                return Err(VsrError::Config(
                    "Expected a relative theme path inside the extension".into(),
                ))
            }
        }
    }
    let path = path.canonicalize().map_err(|e| VsrError::io_path(&path, e))?;
    if !path.starts_with(root) {
        return Err(VsrError::Config("Theme path leaves the extension".into()));
    }
    Ok(path)
}

fn read_theme_file(path: &Path, remaining: &mut u64) -> Result<RawVsCodeTheme> {
    use std::io::Read;

    let file = vsr_workspace::snapshot::open_regular_nofollow(path)
        .map_err(|e| VsrError::io_path(path, e))?;
    let meta = file.metadata().map_err(|e| VsrError::io_path(path, e))?;
    let too_large = || VsrError::Config("Theme and includes exceed 4 MiB".into());
    if meta.len() > *remaining {
        return Err(too_large());
    }
    let mut text = String::new();
    file.take(*remaining + 1).read_to_string(&mut text).map_err(|e| VsrError::io_path(path, e))?;
    *remaining = remaining.checked_sub(text.len() as u64).ok_or_else(too_large)?;
    parse_jsonc(&text)
}

fn load_theme_chain(mut path: PathBuf, root: Option<&Path>) -> Result<ColorTheme> {
    let mut paths = Vec::new();
    let mut layers = Vec::new();
    let mut remaining = MAX_THEME_BYTES;
    let mut theme = loop {
        if paths.contains(&path) {
            paths.push(path);
            return Err(VsrError::Config(format!(
                "Theme include cycle detected: {}",
                format_theme_path_chain(&paths)
            )));
        }
        if paths.len() >= MAX_THEME_FILES {
            return Err(VsrError::Config("Theme include chain exceeds 16 files".into()));
        }
        let raw = read_theme_file(&path, &mut remaining).map_err(|err| match paths.last() {
            Some(from) => VsrError::Config(format!(
                "Unable to load theme include '{}' from '{}': {err}",
                path.display(),
                from.display()
            )),
            None => err,
        })?;
        let Some(include) = raw.include.as_deref() else {
            let mut theme = builtin_theme_for_kind(theme_kind_from_type(raw.theme_type.as_deref()));
            apply_raw_theme(&mut theme, raw);
            break theme;
        };
        let include = include.trim();
        if include.is_empty() {
            return Err(VsrError::Config(format!(
                "Theme include in '{}' is empty",
                path.display()
            )));
        }
        let parent =
            path.parent().ok_or_else(|| VsrError::Config("Missing theme folder".into()))?;
        let next = match root {
            Some(root) => extension_theme_path(root, parent, Path::new(include)),
            None => Ok(parent.join(include)),
        }
        .map_err(|e| {
            VsrError::Config(format!(
                "Unable to load theme include '{include}' from '{}': {e}",
                path.display()
            ))
        })?;
        paths.push(path);
        layers.push(raw);
        path = next;
    };
    for raw in layers.into_iter().rev() {
        apply_raw_theme(&mut theme, raw);
    }
    Ok(theme)
}

fn format_theme_path_chain(paths: &[PathBuf]) -> String {
    paths.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join(" -> ")
}

fn theme_kind_from_type(theme_type: Option<&str>) -> ThemeKind {
    match theme_type.map(str::to_ascii_lowercase).as_deref() {
        Some("light") => ThemeKind::Light,
        Some("hc") | Some("hcblack") | Some("highcontrast") => ThemeKind::HighContrastDark,
        Some("hclight") | Some("highcontrastlight") => ThemeKind::HighContrastLight,
        _ => ThemeKind::Dark,
    }
}

fn builtin_theme_for_kind(kind: ThemeKind) -> ColorTheme {
    match kind {
        ThemeKind::Light | ThemeKind::HighContrastLight => ColorTheme::light_modern(),
        ThemeKind::HighContrastDark => ColorTheme::high_contrast_dark(),
        ThemeKind::Dark => ColorTheme::dark_modern(),
    }
}

fn apply_raw_theme(theme: &mut ColorTheme, raw: RawVsCodeTheme) {
    let RawVsCodeTheme {
        name,
        theme_type,
        include: _,
        colors,
        token_colors,
        semantic_token_colors,
        semantic_highlighting,
    } = raw;
    if theme_type.is_some() {
        theme.kind = theme_kind_from_type(theme_type.as_deref());
    }

    if let Some(name) = name {
        theme.id = name
            .to_ascii_lowercase()
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect();
        theme.name = name;
    }

    for (key, value) in &colors {
        theme.raw_colors.insert(key.clone(), value.clone());
        apply_vscode_color(&mut theme.colors, key, value);
    }

    if let Some(enabled) = semantic_highlighting.as_ref().and_then(Value::as_bool) {
        theme.semantic_highlighting = Some(enabled);
    }
    if let Some(semantic_token_colors) = semantic_token_colors {
        for (selector, value) in semantic_token_colors {
            theme.raw_semantic_token_colors.insert(selector, value);
        }
    }

    for entry in token_colors {
        let scopes = match entry.scope {
            Some(RawScope::Single(s)) => s
                .split(',')
                .map(|part| part.trim().to_owned())
                .filter(|part| !part.is_empty())
                .collect(),
            Some(RawScope::List(list)) => list,
            None => Vec::new(),
        };

        if let Some(fg) = entry.settings.foreground.as_deref() {
            apply_token_scopes(&mut theme.token_colors, &scopes, fg);
        }

        let parsed_style =
            entry.settings.font_style.as_deref().map(parse_font_style).unwrap_or_default();
        if entry.settings.font_style.is_some() {
            apply_token_styles(&mut theme.token_colors.styles, &scopes, parsed_style);
        }

        theme.raw_token_rules.push(TokenColorRule {
            name: entry.name,
            scope: scopes,
            foreground: entry.settings.foreground,
            font_style: entry.settings.font_style,
            parsed_style,
        });
    }
}

fn apply_vscode_color(c: &mut ThemeColors, key: &str, value: &str) {
    let v = || value.to_owned();
    match key {
        "foreground" => c.foreground = v(),
        "focusBorder" => c.focus_border = v(),
        "titleBar.activeBackground" => c.title_bar_bg = v(),
        "titleBar.activeForeground" => c.title_bar_fg = v(),
        "titleBar.border" => c.title_bar_border = v(),
        "commandCenter.background" => c.command_center_bg = v(),
        "commandCenter.border" => c.command_center_border = v(),
        "activityBar.background" => c.activity_bar_bg = v(),
        "activityBar.foreground" => c.activity_bar_fg = v(),
        "activityBar.inactiveForeground" => c.activity_bar_inactive_fg = v(),
        "activityBar.border" => c.activity_bar_border = v(),
        "activityBar.activeBorder" => c.activity_bar_active_border = v(),
        "activityBarBadge.background" => c.badge_bg = v(),
        "activityBarBadge.foreground" => c.badge_fg = v(),
        "sideBar.background" => c.side_bar_bg = v(),
        "sideBar.foreground" => c.side_bar_fg = v(),
        "sideBar.border" => c.side_bar_border = v(),
        "sideBarSectionHeader.background" => c.side_bar_section_header_bg = v(),
        "list.hoverBackground" => c.list_hover_bg = v(),
        "list.activeSelectionBackground" => c.list_active_selection_bg = v(),
        "list.activeSelectionForeground" => c.list_active_selection_fg = v(),
        "editorGroupHeader.tabsBackground" => c.tab_bar_bg = v(),
        "tab.activeBackground" => c.tab_active_bg = v(),
        "tab.activeForeground" => c.tab_active_fg = v(),
        "tab.activeBorderTop" => c.tab_active_border_top = v(),
        "tab.inactiveBackground" => c.tab_inactive_bg = v(),
        "tab.inactiveForeground" => c.tab_inactive_fg = v(),
        "tab.border" => c.tab_border = v(),
        "editor.background" => c.editor_bg = v(),
        "editor.foreground" => c.editor_fg = v(),
        "editorCursor.foreground" => c.editor_cursor = v(),
        "editor.selectionBackground" => c.editor_selection_bg = v(),
        "editor.lineHighlightBackground" => c.editor_line_highlight_bg = v(),
        "editorHint.foreground" => c.hint_fg = v(),
        "editorBracketHighlight.foreground1" => c.bracket_pair_1 = v(),
        "editorBracketHighlight.foreground2" => c.bracket_pair_2 = v(),
        "editorBracketHighlight.foreground3" => c.bracket_pair_3 = v(),
        "editorGutter.background" => c.editor_gutter_bg = v(),
        "editorLineNumber.foreground" => c.editor_line_number_fg = v(),
        "editorLineNumber.activeForeground" => c.editor_line_number_active_fg = v(),
        "editor.findMatchBackground" => c.editor_find_match_bg = v(),
        "editor.findMatchHighlightBackground" => c.editor_find_match_highlight_bg = v(),
        "editorError.foreground" => c.error_fg = v(),
        "editorWarning.foreground" => c.warning_fg = v(),
        "editorInfo.foreground" => c.info_fg = v(),
        "panel.background" => c.panel_bg = v(),
        "panel.border" => c.panel_border = v(),
        "panelTitle.activeForeground" => c.panel_title_active_fg = v(),
        "panelTitle.inactiveForeground" => c.panel_title_inactive_fg = v(),
        "panelTitle.activeBorder" => c.panel_title_active_border = v(),
        "terminal.background" => c.terminal_bg = v(),
        "terminal.foreground" => c.terminal_fg = v(),
        "terminalCursor.foreground" => c.terminal_cursor = v(),
        "statusBar.background" => c.status_bar_bg = v(),
        "statusBar.foreground" => c.status_bar_fg = v(),
        "statusBar.border" => c.status_bar_border = v(),
        "statusBar.noFolderBackground" => c.status_bar_no_folder_bg = v(),
        "input.background" => c.input_bg = v(),
        "input.foreground" => c.input_fg = v(),
        "input.border" => c.input_border = v(),
        "scrollbarSlider.background" => c.scrollbar_slider_bg = v(),
        "scrollbarSlider.hoverBackground" => c.scrollbar_slider_hover_bg = v(),
        _ => {}
    }
}

fn apply_token_scopes(tokens: &mut TokenColors, scopes: &[String], fg: &str) {
    for scope in scopes {
        let s = scope.to_ascii_lowercase();
        if s == "comment" || s.starts_with("comment.") {
            tokens.comment = fg.to_owned();
        } else if s == "string" || s.starts_with("string.") {
            tokens.string = fg.to_owned();
        } else if s == "constant.numeric" || s.starts_with("constant.numeric.") {
            tokens.number = fg.to_owned();
        } else if s.starts_with("constant.character.escape") {
            tokens.escape = fg.to_owned();
        } else if s == "constant" || s.starts_with("constant.") {
            tokens.constant = fg.to_owned();
        } else if s.starts_with("keyword.control") {
            tokens.control_keyword = fg.to_owned();
        } else if s.starts_with("keyword.operator") {
            tokens.operator = fg.to_owned();
        } else if s == "keyword" || s.starts_with("keyword.") || s.starts_with("storage.type") {
            tokens.keyword = fg.to_owned();
        } else if s.starts_with("entity.name.type")
            || s.starts_with("entity.name.class")
            || s.starts_with("support.type")
        {
            tokens.type_name = fg.to_owned();
        } else if s.starts_with("entity.name.function") || s.starts_with("support.function") {
            tokens.function = fg.to_owned();
            tokens.method = fg.to_owned();
        } else if s.starts_with("entity.name.tag") {
            tokens.tag = fg.to_owned();
        } else if s.starts_with("entity.other.attribute-name") {
            tokens.attribute = fg.to_owned();
        } else if s.starts_with("variable.parameter") {
            tokens.parameter = fg.to_owned();
        } else if s == "variable" || s.starts_with("variable.") {
            tokens.variable = fg.to_owned();
        } else if s.starts_with("punctuation") {
            tokens.punctuation = fg.to_owned();
        }
    }
}

fn apply_token_styles(styles: &mut TokenStyles, scopes: &[String], style: TokenStyle) {
    for scope in scopes {
        let s = scope.to_ascii_lowercase();
        if s == "comment" || s.starts_with("comment.") {
            styles.comment = style;
        } else if s == "string" || s.starts_with("string.") {
            styles.string = style;
        } else if s == "constant.numeric" || s.starts_with("constant.numeric.") {
            styles.number = style;
        } else if s.starts_with("constant.character.escape") {
            styles.escape = style;
        } else if s == "constant" || s.starts_with("constant.") {
            styles.constant = style;
        } else if s.starts_with("keyword.control") {
            styles.control_keyword = style;
        } else if s.starts_with("keyword.operator") {
            styles.operator = style;
        } else if s == "keyword" || s.starts_with("keyword.") || s.starts_with("storage.type") {
            styles.keyword = style;
        } else if s.starts_with("entity.name.type")
            || s.starts_with("entity.name.class")
            || s.starts_with("support.type")
        {
            styles.type_name = style;
        } else if s.starts_with("entity.name.function") || s.starts_with("support.function") {
            styles.function = style;
            styles.method = style;
        } else if s.starts_with("entity.name.tag") {
            styles.tag = style;
        } else if s.starts_with("entity.other.attribute-name") {
            styles.attribute = style;
        } else if s.starts_with("variable.parameter") {
            styles.parameter = style;
        } else if s == "variable" || s.starts_with("variable.") {
            styles.variable = style;
        } else if s.starts_with("punctuation") {
            styles.punctuation = style;
        }
    }
}
