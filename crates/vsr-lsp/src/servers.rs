use std::collections::HashMap;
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
    discover_with(find_in_path)
}

fn discover_with(mut lookup: impl FnMut(&str) -> Option<PathBuf>) -> Vec<DiscoveredServer> {
    // Share hits and misses only within this pass. A later launch must
    // resolve its executable again, even if discovery just succeeded.
    let mut commands = HashMap::new();
    DEFAULT_SERVERS
        .iter()
        .cloned()
        .map(|spec| {
            let executable =
                commands.entry(spec.command).or_insert_with(|| lookup(spec.command)).clone();
            DiscoveredServer { spec, executable }
        })
        .collect()
}

/// Accept an explicit absolute executable or search only absolute PATH entries.
/// Preserve symlinks so virtual environments keep their selected interpreter.
#[must_use]
pub fn find_in_path(binary: &str) -> Option<PathBuf> {
    let direct = Path::new(binary);
    if direct.is_absolute() {
        return is_executable(direct).then(|| direct.to_path_buf());
    }
    if direct.file_name()? != direct.as_os_str() {
        return None;
    }
    let path_var = std::env::var_os("PATH")?;
    search_directories(binary, std::env::split_paths(&path_var), is_executable)
}

fn search_directories(
    binary: &str,
    dirs: impl Iterator<Item = PathBuf>,
    executable: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    for dir in dirs.filter(|path| path.is_absolute()) {
        let candidate = dir.join(binary);
        if executable(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{binary}.{ext}"));
                if executable(&with_ext) {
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_discovery_shares_hits_and_misses_only_within_one_pass() {
        let mut calls = HashMap::<String, usize>::new();
        for pass in 1..=2 {
            let servers = discover_with(|command| {
                *calls.entry(command.to_owned()).or_default() += 1;
                (command == "clangd").then(|| PathBuf::from("clangd"))
            });
            assert_eq!(servers.len(), DEFAULT_SERVERS.len());
            for (entry, spec) in servers.iter().zip(DEFAULT_SERVERS) {
                assert_eq!(&entry.spec, spec);
                assert_eq!(entry.is_available(), spec.command == "clangd");
                assert_eq!(calls[spec.command], pass);
            }
        }
    }

    #[test]
    fn executable_search_skips_empty_and_relative_directories() {
        let exe = std::env::current_exe().expect("test binary");
        let name = exe.file_name().expect("file name").to_str().expect("UTF-8 binary name");
        let dirs = [
            PathBuf::new(),
            ".".into(),
            "relative".into(),
            exe.parent().expect("test directory").to_owned(),
        ];
        // Even a matching executable in the working directory must never
        // be considered. Do not rely on the CI runner's current directory.
        assert_eq!(search_directories(name, dirs.clone().into_iter(), |_| true), Some(exe.clone()));
        assert_eq!(search_directories(name, dirs.into_iter(), is_executable), Some(exe.clone()));
        assert_eq!(find_in_path(exe.to_str().expect("UTF-8 test path")), Some(exe.clone()));
        assert!(find_in_path(&format!("./{name}")).is_none());
        assert!(find_in_path("").is_none());
    }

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
