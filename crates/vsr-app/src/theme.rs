//! Maps `vsr-config::ColorTheme` into cached `egui::Color32` values, `egui::Visuals`,
//! syntax token colors, and crisp language badges.

use egui::{Color32, Context, CornerRadius, Stroke, Visuals};
use vsr_config::{parse_hex_color, ColorTheme, Rgba, ThemeKind};
use vsr_core::{DiagnosticSeverity, LanguageId};
use vsr_git::GitFileState;
use vsr_syntax::HighlightKind;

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

/// Pre-parsed `Color32` cache for a [`ColorTheme`] so rendering does zero hex parsing per frame.
#[derive(Debug, Clone)]
pub struct ThemePalette {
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
}

impl ThemePalette {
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

        Self {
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
        }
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

/// Returns a crisp 2-char badge label and accent color for a language icon.
pub const fn language_badge(lang: LanguageId) -> (&'static str, Color32) {
    match lang {
        LanguageId::Rust => ("RS", Color32::from_rgb(0xDE, 0xA5, 0x84)),
        LanguageId::TypeScript => ("TS", Color32::from_rgb(0x31, 0x78, 0xC6)),
        LanguageId::JavaScript => ("JS", Color32::from_rgb(0xF1, 0xE0, 0x5A)),
        LanguageId::Tsx => ("TX", Color32::from_rgb(0x31, 0x78, 0xC6)),
        LanguageId::Jsx => ("JX", Color32::from_rgb(0x61, 0xDA, 0xFB)),
        LanguageId::Json | LanguageId::Jsonc => ("{}", Color32::from_rgb(0xCB, 0xCB, 0x41)),
        LanguageId::Toml => ("TM", Color32::from_rgb(0x9C, 0x42, 0x21)),
        LanguageId::Yaml => ("YM", Color32::from_rgb(0xCB, 0x17, 0x1E)),
        LanguageId::Python => ("PY", Color32::from_rgb(0x37, 0x76, 0xAB)),
        LanguageId::Go => ("GO", Color32::from_rgb(0x00, 0xAD, 0xD8)),
        LanguageId::C => ("C", Color32::from_rgb(0x55, 0x55, 0xFF)),
        LanguageId::Cpp => ("C+", Color32::from_rgb(0xF3, 0x4B, 0x7D)),
        LanguageId::Html => ("HT", Color32::from_rgb(0xE3, 0x4C, 0x26)),
        LanguageId::Css => ("CS", Color32::from_rgb(0x56, 0x3D, 0x7C)),
        LanguageId::Markdown => ("MD", Color32::from_rgb(0x51, 0x9A, 0xBA)),
        LanguageId::Shell => ("SH", Color32::from_rgb(0x89, 0xE0, 0x51)),
        LanguageId::Sql => ("SQ", Color32::from_rgb(0xE3, 0x8C, 0x00)),
        LanguageId::PlainText => ("TX", Color32::from_rgb(0x8C, 0x8C, 0x8C)),
    }
}
