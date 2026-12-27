//! VS Code-compatible configuration, JSONC parsing, partial settings updates, themes,
//! keybindings, and snippets for VSRustium.

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used)]

pub mod jsonc;
pub mod keybindings;
pub mod settings;
pub mod snippets;
pub mod theme;

pub use jsonc::{parse_jsonc, parse_jsonc_value, strip_jsonc};
pub use keybindings::{
    load_keybindings, CompiledKeybinding, KeyChord, KeyEventSpec, Keybinding, KeybindingMatcher,
    Modifiers,
};
pub use settings::{
    AutoClosingBrackets, AutoSave, CursorBlinking, LineNumbers, RenderWhitespace, Settings,
    SettingsPatch, TelemetryLevel, WordWrap,
};
pub use snippets::{
    load_snippets_dir, load_snippets_from_json, Snippet, SnippetBody, SnippetPrefix,
};
pub use theme::{
    builtin_themes, find_theme, load_theme_from_file, load_theme_from_json, parse_hex_color,
    ColorTheme, Rgba, ThemeColors, ThemeKind, TokenColorRule, TokenColors,
};
