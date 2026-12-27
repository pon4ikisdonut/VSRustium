use std::path::{Path, PathBuf};

use serde::Serialize;
use vsr_core::LanguageId;

/// Default language server launch specification for a language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LspServerSpec {
    pub language: LanguageId,
    pub command: &'static str,
    pub args: &'static [&'static str],
    pub display_name: &'static str,
}

/// Discovery result combining a server spec with its resolved `PATH` executable, if installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredServer {
    pub spec: LspServerSpec,
    pub executable: Option<PathBuf>,
}

impl DiscoveredServer {
    #[must_use]
    pub fn is_available(&self) -> bool {
        self.executable.is_some()
    }
}

/// Built-in default mapping table for popular language servers.
pub const DEFAULT_SERVERS: &[LspServerSpec] = &[
    LspServerSpec {
        language: LanguageId::Rust,
        command: "rust-analyzer",
        args: &[],
        display_name: "rust-analyzer",
    },
    LspServerSpec {
        language: LanguageId::TypeScript,
        command: "typescript-language-server",
        args: &["--stdio"],
        display_name: "TypeScript Language Server",
    },
    LspServerSpec {
        language: LanguageId::Tsx,
        command: "typescript-language-server",
        args: &["--stdio"],
        display_name: "TypeScript Language Server",
    },
    LspServerSpec {
        language: LanguageId::JavaScript,
        command: "typescript-language-server",
        args: &["--stdio"],
        display_name: "TypeScript Language Server",
    },
    LspServerSpec {
        language: LanguageId::Jsx,
        command: "typescript-language-server",
        args: &["--stdio"],
        display_name: "TypeScript Language Server",
    },
    LspServerSpec {
        language: LanguageId::Python,
        command: "pyright-langserver",
        args: &["--stdio"],
        display_name: "Pyright",
    },
    LspServerSpec {
        language: LanguageId::Go,
        command: "gopls",
        args: &["serve"],
        display_name: "gopls",
    },
    LspServerSpec { language: LanguageId::C, command: "clangd", args: &[], display_name: "clangd" },
    LspServerSpec {
        language: LanguageId::Cpp,
        command: "clangd",
        args: &[],
        display_name: "clangd",
    },
];

/// Returns the default language server specification for `language`, if one is defined.
#[must_use]
pub fn default_server_for_language(language: LanguageId) -> Option<LspServerSpec> {
    DEFAULT_SERVERS.iter().find(|spec| spec.language == language).cloned()
}

/// Checks availability of every configured default language server on `PATH`.
#[must_use]
pub fn discover_available_servers() -> Vec<DiscoveredServer> {
    DEFAULT_SERVERS
        .iter()
        .cloned()
        .map(|spec| {
            let executable = find_in_path(spec.command);
            DiscoveredServer { spec, executable }
        })
        .collect()
}

/// Searches `PATH` for an executable named `binary`.
#[must_use]
pub fn find_in_path(binary: &str) -> Option<PathBuf> {
    let direct = Path::new(binary);
    if direct.components().count() > 1 {
        return is_executable(direct).then(|| direct.to_path_buf());
    }

    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if is_executable(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{binary}.{ext}"));
                if is_executable(&with_ext) {
                    return Some(with_ext);
                }
            }
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_popular_languages() {
        assert_eq!(
            default_server_for_language(LanguageId::Rust).map(|s| s.command),
            Some("rust-analyzer")
        );
        assert_eq!(
            default_server_for_language(LanguageId::TypeScript).map(|s| s.command),
            Some("typescript-language-server")
        );
        assert_eq!(
            default_server_for_language(LanguageId::Python).map(|s| s.command),
            Some("pyright-langserver")
        );
        assert_eq!(default_server_for_language(LanguageId::Go).map(|s| s.command), Some("gopls"));
        assert_eq!(default_server_for_language(LanguageId::Cpp).map(|s| s.command), Some("clangd"));
        assert!(default_server_for_language(LanguageId::PlainText).is_none());
    }

    #[test]
    fn finds_sh_on_path_on_unix() {
        #[cfg(unix)]
        assert!(find_in_path("sh").is_some());
        assert!(find_in_path("definitely-nonexistent-vsr-binary-xyz").is_none());
    }
}
