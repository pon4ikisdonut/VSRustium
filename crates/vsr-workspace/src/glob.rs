use crate::error::{Result, WorkspaceError};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug)]
struct SiblingRules {
    set: GlobSet,
    rules: Vec<(String, String)>,
}

/// Compiled glob matcher with explicit `literal_separator(true)` semantics.
///
/// With `literal_separator(true)`, ordinary wildcards (`*`, `?`) never cross path separators:
/// - `assets/*.png` matches `assets/banner.png` only (NOT `assets/icons/tile.png`).
/// - `assets/**/*.png` matches both `assets/banner.png` and `assets/icons/tile.png`.
#[derive(Debug, Clone)]
pub struct GlobFilter {
    set: GlobSet,
    patterns: Vec<String>,
    siblings: Option<Arc<SiblingRules>>,
}

impl Default for GlobFilter {
    fn default() -> Self {
        Self::empty()
    }
}

impl GlobFilter {
    /// Create a filter that matches nothing.
    pub fn empty() -> Self {
        Self { set: GlobSet::empty(), patterns: Vec::new(), siblings: None }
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

        Ok(Self { set, patterns: stored, siblings: None })
    }

    /// A matching name can be hidden only if the current directory contains
    /// a specific entry. Templates never become filesystem paths or commands.
    pub fn with_siblings(
        mut self,
        rules: &[(String, String)],
        case_insensitive: bool,
    ) -> Result<Self> {
        if rules.is_empty() {
            self.siblings = None;
            return Ok(self);
        }
        let mut globs = Vec::with_capacity(rules.len());
        for (glob, when) in rules {
            if glob.trim().is_empty()
                || matches!(when.as_str(), "" | "." | "..")
                || when.len() > 1024
                || when.contains(['/', '\\', '\0', ':'])
                || when.matches("$(basename)").count() > 1
            {
                return Err(WorkspaceError::InvalidSibling(glob.clone()));
            }
            globs.push(glob);
        }
        let set = Self::from_patterns(&globs, case_insensitive)?.set;
        self.siblings = Some(Arc::new(SiblingRules { set, rules: rules.to_vec() }));
        Ok(self)
    }

    pub fn sibling_patterns(&self) -> &[(String, String)] {
        self.siblings.as_ref().map_or(&[], |x| x.rules.as_slice())
    }

    pub fn same_rules(&self, other: &Self) -> bool {
        self.patterns == other.patterns && self.sibling_patterns() == other.sibling_patterns()
    }

    pub(crate) fn sibling_matches(
        &self,
        rel: &Path,
        mut has_entry: impl FnMut(&OsStr) -> bool,
    ) -> bool {
        let Some(rules) = &self.siblings else { return false };
        let (Some(stem), Some(name)) = (rel.file_stem(), rel.file_name()) else {
            return false;
        };
        let mut matches = |path: &Path| {
            rules.set.matches(path).into_iter().any(|index| {
                let when = &rules.rules[index].1;
                if let Some((prefix, suffix)) = when.split_once("$(basename)") {
                    let mut candidate = OsString::from(prefix);
                    candidate.push(stem);
                    candidate.push(suffix);
                    has_entry(&candidate)
                } else {
                    has_entry(OsStr::new(when))
                }
            })
        };
        matches(rel) || (rel != Path::new(name) && matches(Path::new(name)))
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
        self.patterns.is_empty() && self.siblings.is_none()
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

    /// Test unconditional exclusions against the relative path and its basename.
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
