use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;

/// Supported programming and markup language identifiers (aligned with VS Code IDs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LanguageId {
    Rust,
    TypeScript,
    JavaScript,
    #[serde(rename = "typescriptreact")]
    Tsx,
    #[serde(rename = "javascriptreact")]
    Jsx,
    Json,
    Jsonc,
    Toml,
    Yaml,
    Python,
    Go,
    C,
    Cpp,
    Html,
    Css,
    Markdown,
    #[serde(rename = "shellscript")]
    Shell,
    Sql,
    #[default]
    #[serde(rename = "plaintext")]
    PlainText,
}

impl LanguageId {
    /// Infers a language identifier from a file extension (with or without leading `.`).
    #[must_use]
    pub fn from_extension(ext: &str) -> Self {
        let ext = ext.strip_prefix('.').unwrap_or(ext);
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Self::Rust,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "js" | "mjs" | "cjs" => Self::JavaScript,
            "tsx" => Self::Tsx,
            "jsx" => Self::Jsx,
            "json" => Self::Json,
            "jsonc" => Self::Jsonc,
            "toml" => Self::Toml,
            "yaml" | "yml" => Self::Yaml,
            "py" | "pyi" | "pyw" => Self::Python,
            "go" => Self::Go,
            "c" | "h" => Self::C,
            "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" | "ino" => Self::Cpp,
            "html" | "htm" | "xhtml" => Self::Html,
            "css" | "scss" | "sass" | "less" => Self::Css,
            "md" | "markdown" | "mdx" => Self::Markdown,
            "sh" | "bash" | "zsh" | "ksh" | "fish" => Self::Shell,
            "sql" => Self::Sql,
            _ => Self::PlainText,
        }
    }

    /// Infers a language identifier from a file name (handling special filenames and extensions).
    #[must_use]
    pub fn from_filename(filename: &str) -> Self {
        let lower = filename.to_ascii_lowercase();
        match lower.as_str() {
            "cargo.toml" | "cargo.lock" | "pyproject.toml" | "rustfmt.toml" | "clippy.toml" => {
                return Self::Toml;
            }
            "settings.json" | "keybindings.json" | "launch.json" | "tasks.json"
            | "tsconfig.json" | "jsconfig.json" => {
                return Self::Jsonc;
            }
            ".bashrc" | ".bash_profile" | ".zshrc" | ".profile" | ".env" | ".env.example"
            | "makefile" | "gnumakefile" => {
                return Self::Shell;
            }
            _ => {}
        }

        if let Some(ext) = Path::new(filename).extension().and_then(|e| e.to_str()) {
            Self::from_extension(ext)
        } else {
            Self::PlainText
        }
    }

    /// Infers a language identifier from a filesystem path.
    #[must_use]
    pub fn from_path(path: &Path) -> Self {
        path.file_name().and_then(|n| n.to_str()).map_or(Self::PlainText, Self::from_filename)
    }

    /// Returns the VS Code language identifier string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Tsx => "typescriptreact",
            Self::Jsx => "javascriptreact",
            Self::Json => "json",
            Self::Jsonc => "jsonc",
            Self::Toml => "toml",
            Self::Yaml => "yaml",
            Self::Python => "python",
            Self::Go => "go",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Html => "html",
            Self::Css => "css",
            Self::Markdown => "markdown",
            Self::Shell => "shellscript",
            Self::Sql => "sql",
            Self::PlainText => "plaintext",
        }
    }

    /// Returns the human-readable language name shown in the status bar.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::TypeScript => "TypeScript",
            Self::JavaScript => "JavaScript",
            Self::Tsx => "TypeScript JSX",
            Self::Jsx => "JavaScript JSX",
            Self::Json => "JSON",
            Self::Jsonc => "JSON with Comments",
            Self::Toml => "TOML",
            Self::Yaml => "YAML",
            Self::Python => "Python",
            Self::Go => "Go",
            Self::C => "C",
            Self::Cpp => "C++",
            Self::Html => "HTML",
            Self::Css => "CSS",
            Self::Markdown => "Markdown",
            Self::Shell => "Shell Script",
            Self::Sql => "SQL",
            Self::PlainText => "Plain Text",
        }
    }

    /// Returns the line-comment prefix for this language, if it supports line comments.
    #[must_use]
    pub const fn line_comment_prefix(self) -> Option<&'static str> {
        match self {
            Self::Rust
            | Self::TypeScript
            | Self::JavaScript
            | Self::Tsx
            | Self::Jsx
            | Self::Jsonc
            | Self::Go
            | Self::C
            | Self::Cpp => Some("//"),
            Self::Toml | Self::Yaml | Self::Python | Self::Shell => Some("#"),
            Self::Sql => Some("--"),
            Self::Json | Self::Html | Self::Css | Self::Markdown | Self::PlainText => None,
        }
    }

    /// Returns block-comment `(open, close)` delimiters, if supported.
    #[must_use]
    pub const fn block_comment_delimiters(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Rust
            | Self::TypeScript
            | Self::JavaScript
            | Self::Tsx
            | Self::Jsx
            | Self::Jsonc
            | Self::Go
            | Self::C
            | Self::Cpp
            | Self::Css
            | Self::Sql => Some(("/*", "*/")),
            Self::Html | Self::Markdown => Some(("<!--", "-->")),
            Self::Json | Self::Toml | Self::Yaml | Self::Python | Self::Shell | Self::PlainText => {
                None
            }
        }
    }
}

impl fmt::Display for LanguageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}
