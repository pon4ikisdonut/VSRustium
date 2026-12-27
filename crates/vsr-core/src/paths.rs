use crate::error::{Result, VsrError};
use std::path::{Path, PathBuf};

const APP_DIR_NAME: &str = "vsrustium";

/// Standard filesystem locations for VSRustium configuration, data, and caches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppPaths {
    /// Discovers platform-appropriate directories using XDG / OS conventions.
    #[must_use]
    pub fn discover() -> Self {
        let config_dir =
            dirs::config_dir().unwrap_or_else(|| PathBuf::from(".config")).join(APP_DIR_NAME);
        let data_dir = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from(".local/share"))
            .join(APP_DIR_NAME);
        let cache_dir =
            dirs::cache_dir().unwrap_or_else(|| PathBuf::from(".cache")).join(APP_DIR_NAME);
        Self { config_dir, data_dir, cache_dir }
    }

    /// Creates an `AppPaths` instance anchored at explicit directories (useful in tests).
    #[must_use]
    pub fn from_root_dirs(config_dir: PathBuf, data_dir: PathBuf, cache_dir: PathBuf) -> Self {
        Self { config_dir, data_dir, cache_dir }
    }

    /// Path to user `settings.json`.
    #[must_use]
    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("User").join("settings.json")
    }

    /// Path to user `keybindings.json`.
    #[must_use]
    pub fn keybindings_path(&self) -> PathBuf {
        self.config_dir.join("User").join("keybindings.json")
    }

    /// Directory containing user snippet JSON files.
    #[must_use]
    pub fn snippets_dir(&self) -> PathBuf {
        self.config_dir.join("User").join("snippets")
    }

    /// Directory containing user-installed extensions.
    #[must_use]
    pub fn extensions_dir(&self) -> PathBuf {
        self.data_dir.join("extensions")
    }

    /// Path to persisted recent workspace folders list.
    #[must_use]
    pub fn recent_workspaces_path(&self) -> PathBuf {
        self.data_dir.join("recent_workspaces.json")
    }

    /// Creates the standard directory hierarchy if it does not yet exist.
    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [
            self.config_dir.join("User"),
            self.snippets_dir(),
            self.extensions_dir(),
            self.cache_dir.clone(),
        ] {
            std::fs::create_dir_all(&dir).map_err(|source| VsrError::io_path(dir, source))?;
        }
        Ok(())
    }

    /// Returns the conventional VS Code user `settings.json` location for read-only import.
    #[must_use]
    pub fn vscode_user_settings_path() -> Option<PathBuf> {
        dirs::config_dir().map(|base| base.join("Code").join("User").join("settings.json"))
    }

    /// Returns the conventional VS Code extensions directory for read-only inspection.
    #[must_use]
    pub fn vscode_extensions_dir() -> Option<PathBuf> {
        dirs::home_dir().map(|home| home.join(".vscode").join("extensions"))
    }

    /// Returns the existing VS Code `settings.json` path if it exists on disk.
    #[must_use]
    pub fn detect_vscode_settings() -> Option<PathBuf> {
        Self::vscode_user_settings_path().filter(|path| path.is_file())
    }

    /// Checks whether a given path looks like an existing VS Code settings file.
    #[must_use]
    pub fn is_existing_file(path: &Path) -> bool {
        path.is_file()
    }
}
