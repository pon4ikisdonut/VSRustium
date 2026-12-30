use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::Preview;
use crate::lsp_host::{file_uri_to_path, range_from_lsp};
use vsr_core::{LanguageId, Position, Range};
use vsr_editor::TextBuffer;
use vsr_lsp::LspLocation;
use vsr_workspace::snapshot::{open_regular_nofollow, regular_metadata, FileSnapshot};

const PREVIEW_LIMIT: u64 = 2 * 1024 * 1024;
const DIRECT_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Target {
    pub(crate) path: PathBuf,
    pub(crate) range: Range,
    pub(crate) label: String,
    root: Option<PathBuf>,
    direct: bool,
}

pub(super) enum Loaded {
    Preview(Preview),
    Jump(Position, Option<(PathBuf, Vec<u8>, FileSnapshot)>),
}

// The editor stores canonical Windows paths with the extended prefix. LSP
// file URIs normally omit it and may lowercase the drive letter.
pub(super) fn key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(text) = path.to_str() {
        let mut path = vsr_lsp::client::normalize_extended_windows_path(text).replace('/', "\\");
        if path.as_bytes().get(1) == Some(&b':') {
            path[..1].make_ascii_uppercase();
        }
        return PathBuf::from(path);
    }
    path.to_owned()
}

fn local_path(uri: &str) -> Option<PathBuf> {
    if uri.contains(['?', '#', '\\']) {
        return None;
    }
    let path = file_uri_to_path(uri)?;
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    for name in
        path.components().filter_map(|c| if let Component::Normal(n) = c { Some(n) } else { None })
    {
        let name = name.to_str()?;
        if name.chars().any(char::is_control) || name.contains('\\') {
            return None;
        }
        #[cfg(windows)]
        if name.contains(':') || name.ends_with([' ', '.']) {
            return None;
        }
    }
    Some(key(&path))
}

// An open buffer still needs this check if the backing path was redirected.
pub(super) fn regular(path: &Path) -> bool {
    path.ancestors()
        .filter(|p| p.is_absolute())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .all(|p| p.symlink_metadata().is_ok_and(|m| regular_metadata(&m, p != path)))
        && path.canonicalize().is_ok_and(|p| key(&p) == path)
}

impl Target {
    // A symbol or Rust lens may only name a file in the issuing folder and language.
    pub(super) fn scoped(
        location: LspLocation,
        roots: &[(PathBuf, String); 1],
        language: LanguageId,
    ) -> Option<Self> {
        let target = Self::from_location(location, roots, false)?;
        (LanguageId::from_path(&target.path) == language).then_some(target)
    }

    pub(super) fn from_location(
        location: LspLocation,
        roots: &[(PathBuf, String)],
        direct: bool,
    ) -> Option<Self> {
        let (_, path) = location.uri.strip_prefix("file://")?.split_once('/')?;
        let lower = path.to_ascii_lowercase();
        if lower.contains("%2f")
            || lower.contains("%5c")
            || lower.split('/').any(|s| matches!(s.replace("%2e", ".").as_str(), "" | "." | ".."))
        {
            return None;
        }
        let path = local_path(&location.uri)?;
        // Device names must never reach even a Windows metadata probe.
        #[cfg(windows)]
        if path.components().any(|component| match component {
            Component::Normal(name) => !name.to_str().is_some_and(crate::state::rename::valid_name),
            _ => false,
        }) {
            return None;
        }
        let range = location.range;
        if path.components().count() > 128 || range.end < range.start {
            return None;
        }
        let root = roots
            .iter()
            .map(|(root, _)| key(root))
            .filter(|r| path.starts_with(r))
            .max_by_key(|r| r.components().count());
        // Only a direct single-result jump can follow a local dependency
        // outside the workspace. No preview probes a path outside the roots.
        if !direct && root.is_none() {
            return None;
        }
        let label = match &root {
            Some(root) if roots.len() == 1 => path.strip_prefix(root).ok()?.display().to_string(),
            _ => path.display().to_string(),
        };
        Some(Self { path, range, label, root, direct })
    }

    fn read(&self, open: bool) -> Result<(PathBuf, Vec<u8>, FileSnapshot), String> {
        if self.root.is_none() && !(self.direct && open) {
            return Err("Target outside the workspace".into());
        }
        let invalid = || "Expected a regular local file without symbolic links".to_owned();
        // Check from the root down so no metadata request traverses a link.
        for component in self.path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if self.root.as_ref().is_some_and(|root| !component.starts_with(root)) {
                continue;
            }
            let metadata = component.symlink_metadata().map_err(|_| invalid())?;
            if !regular_metadata(&metadata, component != self.path) {
                return Err(invalid());
            }
        }
        let canonical = self.path.canonicalize().map_err(|_| invalid())?;
        if key(&canonical) != self.path {
            return Err(invalid());
        }
        let file = open_regular_nofollow(&canonical).map_err(|_| invalid())?;
        let meta = file.metadata().map_err(|_| invalid())?;
        let limit = if self.direct && open { DIRECT_LIMIT } else { PREVIEW_LIMIT };
        if meta.len() > limit {
            return Err("Target file too large".into());
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() as u64 != meta.len() || bytes.contains(&0) {
            return Err("Expected a stable UTF-8 text file".into());
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |t| t.as_nanos());
        let snapshot = FileSnapshot::from_bytes(&bytes, mtime);
        Ok((canonical, bytes, snapshot))
    }

    pub(super) fn load(
        &self,
        memory: Option<(TextBuffer, bool)>,
        expected: Option<FileSnapshot>,
        open: bool,
    ) -> Result<Loaded, String> {
        let (buffer, dirty, disk) = if let Some((buffer, dirty)) = memory {
            (buffer, dirty, None)
        } else {
            let (path, bytes, snapshot) = self.read(open)?;
            if expected.is_some_and(|old| old != snapshot) {
                return Err("Target changed on disk. Repeat the navigation command.".into());
            }
            let text = std::str::from_utf8(&bytes).map_err(|_| "Expected UTF-8 text")?;
            let buffer = TextBuffer::from_text(text.strip_prefix('\u{feff}').unwrap_or(text));
            (buffer, false, Some((path, bytes, snapshot)))
        };
        let position =
            range_from_lsp(&buffer, self.range).ok_or("Invalid UTF-16 target range")?.start;
        if open {
            return Ok(Loaded::Jump(position, disk));
        }
        let mut prefix = String::new();
        let lines = (position.line.saturating_sub(3)..(position.line + 5).min(buffer.len_lines()))
            .map(|line| {
                let len = buffer.line_len_chars(line);
                let start =
                    if line == position.line { position.character.saturating_sub(48) } else { 0 };
                let end = (start + 160).min(len);
                let base = buffer.line_to_char(line);
                let mut text = String::new();
                if start > 0 {
                    text.push('…');
                }
                let mut from = start;
                if line == position.line {
                    text.push_str(
                        &buffer
                            .slice_chars(base + start, base + position.character)
                            .replace('\t', "    "),
                    );
                    prefix = crate::ui::review::text(&text).into_owned();
                    from = position.character;
                }
                text.push_str(&buffer.slice_chars(base + from, base + end).replace('\t', "    "));
                if end < len {
                    text.push('…');
                }
                if let std::borrow::Cow::Owned(escaped) = crate::ui::review::text(&text) {
                    text = escaped;
                }
                (line, text)
            })
            .collect::<Vec<_>>();
        // Only parse the clipped, displayed fragment. This worker runs once per
        // selection, without touching the syntax cache of the open editor.
        let code = lines.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>().join("\n");
        let spans = vsr_syntax::SyntaxHighlighter::new().highlight_range(
            vsr_core::LanguageId::from_path(&self.path),
            &code,
            0,
            code.len(),
        );
        Ok(Loaded::Preview(Preview {
            lines,
            spans,
            prefix,
            position,
            dirty,
            snapshot: disk.map(|(_, _, s)| s),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use vsr_lsp::path_to_file_uri;

    fn location(path: &Path) -> LspLocation {
        LspLocation { uri: path_to_file_uri(path), range: Range::empty_at(Position::zero()) }
    }

    #[test]
    fn peek_definition_anchors_the_visible_prefix_after_tabs_clipping_and_utf16() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let src = root.join("source.rs");
        for (padding, shown) in [(32, 32), (70, 43)] {
            let before = format!("{}字😀fn ", "\t".repeat(padding));
            let buffer = TextBuffer::from_text(&format!("first\n{before}foo() {{}}\n"));
            let mut item = location(&src);
            item.range = Range::empty_at(Position::new(1, before.encode_utf16().count()));
            let target =
                Target::from_location(item, &[(root.clone(), "project".into())], false).unwrap();
            let Loaded::Preview(preview) = target.load(Some((buffer, true)), None, false).unwrap()
            else {
                panic!("no preview")
            };
            let ellipsis = if padding > 48 { "…" } else { "" };
            assert_eq!(preview.prefix, format!("{ellipsis}{}字😀fn ", "    ".repeat(shown)));
            assert_eq!(preview.lines[1].1.strip_prefix(&preview.prefix), Some("foo() {}"));
            assert_eq!(preview.position.character, before.chars().count());
        }
    }

    #[test]
    fn peek_definition_colors_display_bytes_without_shifting_the_source_position() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let before = "\t/* \u{202e}😀 */ fn ";
        let source = format!("// 虹\r\n{before}compute() -> u32 {{ 1 }}\r\n");
        let mut item = location(&root.join("science.rs"));
        item.range = Range::empty_at(Position::new(1, before.encode_utf16().count()));
        let target = Target::from_location(item, &[(root, "lab".into())], false).unwrap();
        let buffer = TextBuffer::from_text(&source);
        let Loaded::Preview(view) = target.load(Some((buffer.clone(), true)), None, false).unwrap()
        else {
            panic!("expected preview");
        };
        assert!(view.dirty);
        assert_eq!(view.position, Position::new(1, before.chars().count()));
        assert_eq!(view.prefix, "    /* \\u{202e}😀 */ fn ");
        assert!(view.lines[1].1[view.prefix.len()..].starts_with("compute"));
        let code = view.lines.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join("\n");
        assert!(!code.contains('\u{202e}'));
        assert!(view.spans.iter().any(|s| &code[s.byte_start..s.byte_end] == "compute"));
        let Loaded::Jump(pos, None) = target.load(Some((buffer, true)), None, true).unwrap() else {
            panic!("expected in-memory jump");
        };
        assert_eq!(pos, view.position);
    }

    #[test]
    fn peek_definition_confines_disk_reads_and_preserves_a_direct_dependency_jump() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("project");
        fs::create_dir(&root).unwrap();
        let roots = [(root.clone(), "project".to_owned())];
        let dependency = base.join("dependency.rs");
        fs::write(&dependency, "fn dep() {}").unwrap();
        assert!(Target::from_location(location(&dependency), &roots, false).is_none());
        let direct = Target::from_location(location(&dependency), &roots, true).unwrap();
        assert!(direct.load(None, None, false).is_err());
        assert!(matches!(direct.load(None, None, true), Ok(Loaded::Jump(_, Some(_)))));
        let traversal = root.join("..").join("dependency.rs");
        assert!(Target::from_location(location(&traversal), &roots, false).is_none());
        for suffix in ["dir%2fother.rs", "dir%5Cother.rs", "%2e/other.rs", "dir//other.rs"] {
            let mut item = location(&root);
            item.uri.push('/');
            item.uri.push_str(suffix);
            assert!(Target::from_location(item, &roots, true).is_none());
        }
        for uri in [
            "https://example.test/a",
            "file://host/a",
            "file:////host/a",
            "file:///a%00b",
            "file:///a?b",
            "file:///a#b",
        ] {
            assert!(local_path(uri).is_none());
        }
        let file = root.join("модуль 😀.rs");
        let mut target = Target::from_location(location(&file), &roots, false).unwrap();
        for bytes in [&[0xff][..], b"a\0b"] {
            fs::write(&file, bytes).unwrap();
            assert!(target.load(None, None, false).is_err());
        }
        fs::File::create(&file).unwrap().set_len(PREVIEW_LIMIT + 1).unwrap();
        assert!(target.load(None, None, false).is_err());
        fs::write(&file, "\u{feff}😀a\r\nb").unwrap();
        target.range = Range::empty_at(Position::new(0, 1));
        assert!(target.load(None, None, false).is_err());
        target.range = Range::empty_at(Position::new(0, 2));
        let Loaded::Preview(preview) = target.load(None, None, false).unwrap() else { panic!() };
        assert_eq!(preview.position, Position::new(0, 1));
        assert_eq!(preview.lines[0].1, "😀a");
    }

    #[cfg(unix)]
    #[test]
    fn peek_definition_rejects_symbolic_files_and_parent_directories() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("project");
        fs::create_dir(&root).unwrap();
        let roots = [(root.clone(), "project".to_owned())];
        fs::write(base.join("outside"), "hidden").unwrap();
        symlink(base.join("outside"), root.join("link")).unwrap();
        symlink(&base, root.join("dir")).unwrap();
        for file in ["link", "dir/outside"] {
            let target = Target::from_location(location(&root.join(file)), &roots, false).unwrap();
            assert!(target.load(None, None, false).is_err());
            assert!(target.load(None, None, true).is_err());
        }
    }
}
