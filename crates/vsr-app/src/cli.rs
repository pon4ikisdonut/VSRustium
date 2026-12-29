//! Native command-line help and single-file navigation.
use anyhow::{ensure, Context, Result};
use std::{ffi::OsStr, path::PathBuf};
use vsr_app::{LogBuffer, VsrApp, VsrAppState};
use vsr_core::AppPaths;

pub(super) const HELP: &str = "\
VSRustium

Usage:
  vsr-app [--profile NAME] [-n] [--] [FILE | FOLDER | WORKSPACE.code-workspace]
  vsr-app [--profile NAME] [-n] -g [--] FILE:LINE[:COLUMN]
  vsr-app [--profile NAME] --smoke-test
  vsr-app --verify-update DIRECTORY
  vsr-app --verify-update-asset FILE
  vsr-app --verify-update-package DIRECTORY CHANNEL RUNTIME
  vsr-app --verify-update-host DIRECTORY CHANNEL

Editor options:
  -g, --goto FILE:LINE[:COLUMN]  Open one existing file after session recovery.
                                Lines and UTF-16 columns start at 1. Column defaults to 1.
  -n, --new-window              Skip automatic reopening of the last workspace.
      --profile NAME            Use or create a profile. Also accepts --profile=NAME.
      --                        Treat the next path literally, even if it starts with '-'.

Without a GUI:
  -h, --help                    Show this help and exit.
  -V, --version                 Print the installed version.
      --smoke-test              Run the headless smoke test.
      --verify-update DIRECTORY Verify a local release without installing it.
      --verify-update-asset FILE
                                Verify one local release asset without installing it.
      --verify-update-package DIRECTORY CHANNEL RUNTIME
                                Verify one local package from the signed manifest for
                                this build OS and architecture. No host probe or install.
                                Windows: portable-zip with windows-MAJOR
                                Linux: standalone, deb, arch or appimage with glibc-MAJOR.MINOR
                                macOS: app-zip with macos-MAJOR.MINOR
      --verify-update-host DIRECTORY CHANNEL
                                Verify the same package, then check the signed minimum.
                                Uses the native version on Windows 10/11 x64 (client),
                                getconf on Linux x86_64 GNU or sw_vers on macOS.
                                No installation. Other builds require manual comparison.

Examples:
  vsr-app -g src/main.rs:42:7
  vsr-app --profile Work --goto \"C:\\My Project\\notes.txt:12\"
  vsr-app -g -- -notes.txt:3
  vsr-app --verify-update-package Downloads deb glibc-2.36
  vsr-app --verify-update-host Downloads deb
";

#[derive(Debug)]
pub(super) struct Goto {
    pub path: PathBuf,
    line: usize,
    column: usize,
}

impl Goto {
    pub const USAGE: &'static str = "Use --goto FILE:LINE[:COLUMN] with positive decimal numbers";

    pub fn parse(value: &OsStr) -> Result<Self> {
        let bytes = value.as_encoded_bytes();
        // Only an absolute Windows drive prefix can contain a non-position
        // colon. Never reinterpret an invalid line as part of another name.
        let drive = if bytes.starts_with(br"\\?\") { 4 } else { 0 };
        let start = match &bytes[drive..] {
            [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic() => drive + 2,
            _ => 0,
        };
        let split = start + bytes[start..].iter().position(|&b| b == b':').context(Self::USAGE)?;
        ensure!(split > 0, Self::USAGE);
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(OsStr::from_bytes(&bytes[..split]))
        };
        #[cfg(not(unix))]
        let path = PathBuf::from(std::str::from_utf8(&bytes[..split]).context(Self::USAGE)?);
        let number = |part: &str| -> Result<usize> {
            ensure!(part.as_bytes().iter().all(u8::is_ascii_digit), Self::USAGE);
            part.parse().ok().filter(|&n| n > 0).context(Self::USAGE)
        };
        let mut fields = std::str::from_utf8(&bytes[split + 1..]).context(Self::USAGE)?.split(':');
        let line = number(fields.next().context(Self::USAGE)?)?;
        let column = fields.next().map(number).transpose()?.unwrap_or(1);
        ensure!(fields.next().is_none(), Self::USAGE);
        Ok(Self { path, line, column })
    }

    pub fn open(&self, log: LogBuffer, paths: AppPaths) -> Result<VsrAppState> {
        // Use the ordinary file's session, even for an explicit jump inside
        // a .code-workspace file. Its contents must not select a workspace.
        let folder = self.path.parent().filter(|p| !p.as_os_str().is_empty());
        let mut state = VsrAppState::new_with_paths(folder.map(PathBuf::from), log, paths)?;
        state.open_file(&self.path).with_context(|| format!("Cannot open {:?}", self.path))?;
        Ok(state)
    }

    pub fn desktop(self, cc: &eframe::CreationContext<'_>, state: VsrAppState) -> Result<VsrApp> {
        let explicit = state.active_tab;
        let mut app = VsrApp::new_desktop(cc, state);
        // Recovery can replace both the buffer and the cursor. Convert only
        // against the final editor, without reading the file into it again.
        ensure!(app.state.active_tab == explicit, "Could not restore the requested editor");
        let doc = app.state.active_doc().context("Expected the requested editor")?;
        let path = doc.path.clone().context("Expected a file-backed editor")?;
        let line = self.line.min(doc.buffer.len_lines());
        let column = doc.buffer.utf16_col_to_char_col(line - 1, self.column - 1);
        app.state.open_file_at(&path, line, column + 1);
        Ok(app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsString, fs, path::Path};
    use vsr_core::Position;

    #[test]
    fn goto_preserves_drives_and_requires_one_or_two_positive_numbers() -> Result<()> {
        for (input, file, line, column) in [
            ("x:3", "x", 3, 1),
            ("src/猫 🐈.rs:09:24", "src/猫 🐈.rs", 9, 24),
            (r"C:\My Files\я.txt:1:2", r"C:\My Files\я.txt", 1, 2),
            ("d:/src/a.rs:30", "d:/src/a.rs", 30, 1),
            (r"\\?\D:\src\a.rs:30", r"\\?\D:\src\a.rs", 30, 1),
        ] {
            let target = Goto::parse(OsStr::new(input))?;
            assert_eq!(target.path.as_os_str(), OsStr::new(file));
            assert_eq!((target.line, target.column), (line, column));
        }
        for value in [
            "",
            "a",
            ":1",
            "a:",
            "a::1",
            "a:1:",
            "a:0",
            "a:1:0",
            "a:+1",
            "a:1:-1",
            "a: 1",
            "a:2:3:4",
            "a:bad:3",
            "a:18446744073709551616",
            r"C:\notes",
            "C:/file:1:",
        ] {
            assert!(Goto::parse(OsStr::new(value)).is_err(), "{value:?}");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn goto_keeps_non_utf8_file_names() -> Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let target = Goto::parse(OsStr::from_bytes(b"src/\xff.rs:2:4"))?;
        assert_eq!(target.path.as_os_str().as_bytes(), b"src/\xff.rs");
        Ok(())
    }

    fn paths(root: &Path) -> AppPaths {
        AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"))
    }

    fn launch(root: &Path, path: &Path, suffix: &str) -> Result<VsrApp> {
        let mut operand = path.as_os_str().to_owned();
        operand.push(suffix);
        let args = crate::Options::parse([OsString::from("-g"), operand].into_iter())?;
        let target = args.goto.unwrap();
        let state = target.open(LogBuffer::default(), paths(root))?;
        target.desktop(&eframe::CreationContext::_new_kittest(egui::Context::default()), state)
    }

    #[test]
    fn goto_uses_recovered_utf16_columns_without_reloading_or_losing_other_drafts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let file = root.join("project").join("備忘 notes.txt");
        fs::create_dir(root.join("project"))?;
        fs::write(&file, "disk")?;
        let state =
            VsrAppState::new_with_paths(Some(file.clone()), LogBuffer::default(), paths(root))?;
        let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut first = VsrApp::new_desktop(&cc, state);
        assert!(first.state.hot_exit_enabled);
        first.state.active_doc_mut().unwrap().insert_text("draft\nЯ😀猫xy");
        first.state.new_untitled_tab();
        first.state.active_doc_mut().unwrap().insert_text("second draft");
        eframe::App::on_exit(&mut first, None);
        drop(first);

        let mut app = launch(root, &file, ":2:5")?;
        assert!(app.state.editor_focused);
        assert_eq!(app.state.tabs.len(), 2);
        assert!(app.state.tabs.iter().all(|tab| tab.is_dirty()));
        let doc = app.state.active_doc_mut().unwrap();
        assert_eq!(doc.path, Some(file.canonicalize()?));
        assert_eq!(doc.buffer.text(), "draft\nЯ😀猫xydisk");
        assert_eq!(doc.cursor_position(), Position::new(1, 3));
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), "disk");
        assert_eq!(fs::read_to_string(&file)?, "disk");
        Ok(())
    }

    #[test]
    fn goto_opens_workspace_json_as_text_and_clamps_to_the_document() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let file = root.join("project").join("notes.code-workspace");
        fs::create_dir(root.join("project"))?;
        fs::write(&file, "{\r\n  \"folders\": []\r\n}")?;
        let app = launch(root, &file, ":999:999")?;
        assert_eq!(app.state.workspace_root, Some(root.join("project").canonicalize()?));
        let doc = app.state.active_doc().unwrap();
        assert_eq!(doc.path, Some(file.canonicalize()?));
        assert_eq!(doc.cursor_position(), Position::new(2, 1));
        Ok(())
    }
}
