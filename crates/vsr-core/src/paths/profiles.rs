//! The original name determines a stable storage key. An optional local display
//! label follows the profile without moving its config, data or cache.
mod labels;
use super::{AppPaths, Result, VsrError};
pub use labels::ProfileList;
use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

const PROFILES: &str = "profiles-v1";
// The hex key must fit in one filesystem component even on a 255-byte limit.
const MAX_BYTES: usize = 120;

fn key(name: &str) -> String {
    let mut key = String::with_capacity(name.len() * 2);
    for byte in name.bytes() {
        let _ = write!(key, "{byte:02x}");
    }
    key
}

fn decode(id: &str) -> Option<String> {
    if id.len() > MAX_BYTES * 2 || !id.len().is_multiple_of(2) || !id.is_ascii() {
        return None;
    }
    let bytes = (0..id.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&id[i..i + 2], 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    let name = String::from_utf8(bytes).ok()?;
    AppPaths::validate_profile_name(&name).ok()?;
    (!name.eq_ignore_ascii_case(AppPaths::DEFAULT_PROFILE) && key(&name) == id).then_some(name)
}

fn ordinary(meta: &fs::Metadata, directory: bool) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // A junction is a reparse point even when file_type reports a directory.
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

// A profile must never silently redirect to a different profile or the default.
// Inspect the two components owned by the profile code, leaving OS roots alone.
fn exists(dir: &Path) -> Result<bool> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if ordinary(&meta, true) => Ok(true),
        Ok(_) => {
            Err(VsrError::Config(format!("Expected a regular directory at {}", dir.display())))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(VsrError::io_path(dir, e)),
    }
}

fn make_dir(dir: &Path, exclusive: bool) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists && !exclusive && exists(dir)? => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists && exclusive => {
            Err(VsrError::Config("This profile already exists".into()))
        }
        Err(e) => Err(VsrError::io_path(dir, e)),
    }
}

impl AppPaths {
    /// The original config, data and cache paths. This name is reserved in every case.
    pub const DEFAULT_PROFILE: &'static str = "Default";

    /// Validate display names for both the command line and the profile chooser.
    pub fn validate_profile_name(name: &str) -> Result<()> {
        if name.is_empty() || name.trim() != name || name.starts_with('-') || name.ends_with('.') {
            return Err(VsrError::Config(
                "Enter a name without surrounding spaces, a leading dash or a trailing dot".into(),
            ));
        }
        if name.len() > MAX_BYTES {
            return Err(VsrError::Config(format!(
                "Profile names can use up to {MAX_BYTES} UTF-8 bytes"
            )));
        }
        if name.chars().any(|c| {
            c.is_control()
                || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                    | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        }) {
            return Err(VsrError::Config(
                "Profile names cannot contain path or control characters".into(),
            ));
        }
        Ok(())
    }

    fn named_profile(&self) -> Option<String> {
        let id = self.config_dir.file_name()?.to_str()?;
        let suffix = Path::new(PROFILES).join(id);
        if !self.profile_roots().iter().all(|p| p.ends_with(&suffix)) {
            return None;
        }
        decode(id)
    }

    fn profile_roots(&self) -> [&Path; 3] {
        [&self.config_dir, &self.data_dir, &self.cache_dir]
    }

    /// The current window's display name, independent of the current workspace.
    #[must_use]
    pub fn profile_name(&self) -> String {
        self.profile_label.as_ref().map_or_else(
            || self.profile_storage_name(),
            |name| name.read().unwrap_or_else(|e| e.into_inner()).clone(),
        )
    }

    /// Stable CLI argument, even if a different window changes the display label.
    #[must_use]
    pub fn profile_storage_name(&self) -> String {
        self.named_profile().unwrap_or_else(|| Self::DEFAULT_PROFILE.to_owned())
    }

    fn base_paths(&self) -> Self {
        if self.named_profile().is_none() {
            return self.clone();
        }
        let [config, data, cache] = self
            .profile_roots()
            .map(|dir| dir.ancestors().nth(2).expect("checked profile suffix").to_path_buf());
        Self::from_root_dirs(config, data, cache)
    }

    fn named_paths(&self, id: &str, label: &str) -> Self {
        let [config, data, cache] = self.profile_roots().map(|p| p.join(PROFILES).join(id));
        let mut paths = Self::from_root_dirs(config, data, cache);
        paths.profile_label = Some(std::sync::Arc::new(std::sync::RwLock::new(label.into())));
        paths
    }

    /// Resolve an existing local configuration for a read-only preview.
    /// Unlike a CLI open, never initialize a missing profile or User directory.
    pub fn profile_source(&self, name: &str) -> Result<Self> {
        Self::validate_profile_name(name)?;
        let base = self.base_paths();
        if !base.config_dir.is_absolute() || !exists(&base.config_dir)? {
            return Err(VsrError::Config("Missing local profile directory".into()));
        }
        if name == Self::DEFAULT_PROFILE {
            return Ok(base);
        }
        let list = ProfileList::read(&base)?;
        let identity = list.identity(name).ok_or_else(|| {
            VsrError::Config("Source profile no longer exists. Refresh Profiles.".into())
        })?;
        let paths = base.named_paths(&key(identity), name);
        if name.eq_ignore_ascii_case(Self::DEFAULT_PROFILE)
            || !exists(&base.config_dir.join(PROFILES))?
            || !exists(&paths.config_dir)?
        {
            return Err(VsrError::Config("Source profile no longer exists".into()));
        }
        Ok(paths)
    }

    /// Open an existing profile or initialize a missing one, as requested by the CLI.
    pub fn open_profile(&self, name: &str) -> Result<Self> {
        if name.eq_ignore_ascii_case(Self::DEFAULT_PROFILE) {
            return Ok(self.base_paths());
        }
        let (paths, _lock) = self.profile_target(name, false)?;
        for root in paths.profile_roots() {
            make_dir(root, false)?;
        }
        paths.ensure_dirs()?;
        Ok(paths)
    }

    /// Reserve a fresh, empty profile. A concurrent creator must receive an error.
    pub fn create_profile(&self, name: &str) -> Result<Self> {
        self.create_profile_with(name, |dir| make_dir(dir, true))
    }

    /// Reserve distinct storage roots before publishing the profile in the chooser.
    /// The publisher must create the configuration directory exclusively, with
    /// any initial User files already complete. Never merge with an existing one.
    pub fn create_profile_with(
        &self,
        name: &str,
        publish: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<Self> {
        let (paths, _lock) = self.profile_target(name, true)?;
        let mut reserved = Vec::new();
        let result = (|| {
            // Data and cache can share one root on Windows. Some portable
            // layouts also use the configuration root for all three.
            for root in [&paths.data_dir, &paths.cache_dir] {
                if *root != paths.config_dir && !reserved.contains(&root) {
                    make_dir(root, true)?;
                    reserved.push(root);
                }
            }
            publish(&paths.config_dir)
        })();
        if let Err(err) = result {
            // A concurrent CLI open may already own the profile. Never delete
            // its files or a directory we didn't successfully reserve.
            if matches!(exists(&paths.config_dir), Ok(false)) {
                for root in reserved {
                    let _ = fs::remove_dir(root);
                }
            }
            return Err(err);
        }
        paths.ensure_dirs()?;
        Ok(paths)
    }

    fn profile_target(&self, name: &str, fresh: bool) -> Result<(Self, labels::ProfileLock)> {
        Self::validate_profile_name(name)?;
        let base = self.base_paths();
        if name.eq_ignore_ascii_case(Self::DEFAULT_PROFILE) {
            return Err(VsrError::Config("The Default profile already exists".into()));
        }
        // Preflight every root before reserving the config directory. In particular,
        // refuse to reattach orphaned data when the user requested an empty profile.
        for root in base.profile_roots() {
            if !root.is_absolute() {
                return Err(VsrError::Config("Profiles require absolute application paths".into()));
            }
            super::create_profile_tree(root)?;
            let parent = root.join(PROFILES);
            make_dir(&parent, false)?;
        }
        let guard = labels::lock(&base)?;
        let list = ProfileList::read(&base)?;
        if fresh {
            list.check_available(name, None)?;
        }
        // The CLI also accepts the original name. Reserving that spelling
        // ensures a delayed window launch can never select another profile.
        let identity = list.identity(name).unwrap_or(name);
        let paths = base.named_paths(&key(identity), list.label(identity).unwrap_or(name));
        for root in paths.profile_roots() {
            if exists(root)? && fresh {
                return Err(VsrError::Config("This profile already exists".into()));
            }
        }
        Ok((paths, guard))
    }

    /// Enumerate profiles for the chooser. Only canonical IDs in real directories
    /// are accepted. Listing never creates or modifies a profile.
    pub fn profile_names(&self) -> Result<Vec<String>> {
        Ok(self.profile_list()?.names())
    }
}

#[cfg(test)]
mod tests;
