use crate::error::{Result, WorkspaceError};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::collections::BTreeMap;
use std::path::Path;

/// Compiled glob matcher with explicit `literal_separator(true)` semantics.
///
/// With `literal_separator(true)`, ordinary wildcards (`*`, `?`) never cross path separators:
/// - `assets/*.png` matches `assets/banner.png` only (NOT `assets/icons/tile.png`).
/// - `assets/**/*.png` matches both `assets/banner.png` and `assets/icons/tile.png`.
#[derive(Debug, Clone)]
pub struct GlobFilter {
    set: GlobSet,
    patterns: Vec<String>,
}

impl Default for GlobFilter {
    fn default() -> Self {
        Self::empty()
    }
}

impl GlobFilter {
    /// Create a filter that matches nothing.
    pub fn empty() -> Self {
        Self { set: GlobSet::empty(), patterns: Vec::new() }
    }

    /// Compile a slice of glob patterns with `literal_separator(true)`.
    pub fn from_patterns<S: AsRef<str>>(patterns: &[S], case_insensitive: bool) -> Result<Self> {
        let mut builder = GlobSetBuilder::new();
        let mut stored = Vec::with_capacity(patterns.len());

        for raw in patterns {
            let pat = raw.as_ref().trim();
            if pat.is_empty() {
                continue;
            }
            let glob = GlobBuilder::new(pat)
                .literal_separator(true)
                .case_insensitive(case_insensitive)
                .build()
                .map_err(|source| WorkspaceError::InvalidGlob {
                    pattern: pat.to_owned(),
                    source,
                })?;
            builder.add(glob);
            stored.push(pat.to_owned());
        }

        let set = builder
            .build()
            .map_err(|source| WorkspaceError::InvalidGlob { pattern: stored.join(", "), source })?;

        Ok(Self { set, patterns: stored })
    }

    /// Compile a VS Code `files.exclude` map (only entries with value `true` are active).
    pub fn from_exclude_map(map: &BTreeMap<String, bool>, case_insensitive: bool) -> Result<Self> {
        let active: Vec<&str> =
            map.iter().filter_map(|(k, enabled)| enabled.then_some(k.as_str())).collect();
        Self::from_patterns(&active, case_insensitive)
    }

    /// Compile a direct-child matcher (`literal_separator(true)`) for convenience.
    pub fn compile_single(pattern: &str, case_insensitive: bool) -> Result<Self> {
        Self::from_patterns(&[pattern], case_insensitive)
    }

    /// Returns `true` if no patterns are compiled.
    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Return the compiled pattern strings.
    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }

    /// Test whether a relative path matches any compiled pattern.
    ///
    /// Callers should pass paths relative to the same workspace root as the patterns.
    pub fn is_match(&self, rel_path: &Path) -> bool {
        if self.patterns.is_empty() {
            return false;
        }
        self.set.is_match(rel_path)
    }

    /// Test whether a path matches either as a full relative path or by its basename alone.
    ///
    /// Useful for VS Code `files.exclude` entries like `**/.git`, `*.pyc`, or `node_modules`.
    pub fn is_excluded(&self, rel_path: &Path) -> bool {
        if self.patterns.is_empty() {
            return false;
        }
        if self.set.is_match(rel_path) {
            return true;
        }
        if let Some(name) = rel_path.file_name() {
            if self.set.is_match(Path::new(name)) {
                return true;
            }
        }
        false
    }
}
