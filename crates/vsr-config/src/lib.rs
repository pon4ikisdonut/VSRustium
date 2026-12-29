//! VS Code-compatible configuration, JSONC parsing, partial settings updates, themes,
//! keybindings (with `when`-clause evaluation), and snippets (with expansion) for VSRustium.

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used)]

pub mod context;
mod files;
pub mod jsonc;
pub mod keybindings;
pub mod settings;
pub mod snippets;
pub mod theme;

pub use context::{eval_when, ContextKeys, ContextValue};
pub use files::{read_config, MAX_CONFIG_BYTES};
pub use jsonc::{parse_jsonc, parse_jsonc_value, strip_jsonc};
pub use keybindings::{
    load_keybindings, save_keybindings, CompiledKeybinding, KeyChord, KeyEventSpec, Keybinding,
    KeybindingMatcher, Modifiers,
};
pub use settings::{
    load_merged_settings, AutoClosingBrackets, AutoSave, CursorBlinking, FileExclusion,
    LineNumbers, RenderWhitespace, Settings, SettingsPatch, TelemetryLevel, WordWrap,
};
pub use snippets::{
    expand_snippet, load_snippets_dir, load_snippets_from_json, ExpandedSnippet, Snippet,
    SnippetBody, SnippetContext, SnippetPrefix, SnippetTabstop,
};
pub use theme::{
    builtin_themes, find_theme, load_extension_theme, load_theme_from_file, load_theme_from_json,
    parse_font_style, parse_hex_color, resolve_semantic_token_color, ColorTheme, Rgba,
    SemanticTokenColor, SemanticTokenSelector, ThemeColors, ThemeKind, TokenColorRule, TokenColors,
    TokenStyle, TokenStyles, KNOWN_TOKEN_MODIFIERS,
};
