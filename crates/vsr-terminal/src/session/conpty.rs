//! Windows working directory and portable-pty's PSEUDOCONSOLE_INHERIT_CURSOR handshake.
use super::lock_unpoisoned;
use crate::error::TerminalError;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, Prefix};
use std::sync::{Arc, Mutex};

pub(super) type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

fn is_cmd(shell: &str) -> bool {
    Path::new(shell)
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("cmd.exe") || s.eq_ignore_ascii_case("cmd"))
}

// CreateProcess accepts these separators, but CMD parses a slash inside
// argv[0] as a switch. Leave arguments and verbatim paths untouched.
pub(super) fn program(shell: &str) -> std::borrow::Cow<'_, str> {
    let path = Path::new(shell);
    if shell.contains('/')
        && is_cmd(shell)
        && path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    {
        return shell.replace('/', "\\").into();
    }
    shell.into()
}

// CMD treats even a canonical local \\?\C:\... path as UNC and silently
// starts in the Windows directory. Only change the spelling of a short
// local drive path that still resolves to the exact original directory.
pub(super) fn working_directory<'a>(shell: &str, cwd: &'a Path) -> Result<&'a Path, TerminalError> {
    if !is_cmd(shell) {
        return Ok(cwd);
    }
    let unsupported = || TerminalError::Spawn {
        shell: shell.into(),
        reason: format!(
            "Cannot use {cwd:?} as a local CMD working directory. \
             Check the folder or choose another shell for UNC, long or special paths."
        ),
    };
    let Some(Component::Prefix(prefix)) = cwd.components().next() else {
        return Ok(cwd);
    };
    match prefix.kind() {
        Prefix::Disk(_) if cwd.as_os_str().encode_wide().count() < 260 => Ok(cwd),
        Prefix::VerbatimDisk(_) if cwd.is_absolute() => {
            let drive =
                cwd.to_str().and_then(|s| s.strip_prefix(r"\\?\")).ok_or_else(unsupported)?;
            let rest = drive.get(2..).and_then(|s| s.strip_prefix('\\')).ok_or_else(unsupported)?;
            if drive.encode_utf16().count() >= 260 || rest.split('\\').any(special_component) {
                return Err(unsupported());
            }
            let ordinary = Path::new(drive);
            let target = ordinary.canonicalize().map_err(|_| unsupported())?;
            if target.as_os_str() != cwd.as_os_str() || !target.is_dir() {
                return Err(unsupported());
            }
            Ok(ordinary)
        }
        _ => Err(unsupported()),
    }
}

fn special_component(name: &str) -> bool {
    if name.ends_with(['.', ' '])
        || name.contains(['/', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
    {
        return true;
    }
    let base = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || base.strip_prefix("COM").or_else(|| base.strip_prefix("LPT")).is_some_and(|n| {
            matches!(n, "¹" | "²" | "³") || (n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        })
}

/// ConPTY waits for the initial position before starting the child. Every new
/// tab starts at row 1, column 1. Only answer the first bytes of the stream,
/// even if the request crosses reads. Never respond to later application data.
pub(super) fn initial_cursor<W: Write>(writer: &Arc<Mutex<W>>) -> impl FnMut(&[u8]) {
    // A blocked reader must not keep the input pipe open during shutdown.
    let writer = Arc::downgrade(writer);
    let mut remaining = b"\x1b[6n".as_slice();
    move |bytes| {
        if remaining.is_empty() {
            return;
        }
        let (expected, rest) = remaining.split_at(bytes.len().min(remaining.len()));
        if !bytes.starts_with(expected) {
            remaining = &[];
            return;
        }
        remaining = rest;
        if remaining.is_empty() {
            if let Some(input) = writer.upgrade() {
                let mut input = lock_unpoisoned(&input);
                if let Err(error) = input.write_all(b"\x1b[1;1R").and_then(|_| input.flush()) {
                    tracing::debug!(%error, "Failed to acknowledge ConPTY cursor request");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{TerminalSession, TerminalSpawnOptions};
    use super::{initial_cursor, lock_unpoisoned, program, working_directory, Arc, Mutex, Path};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    #[test]
    fn replies_to_the_initial_cursor_request_once_across_read_boundaries() {
        let request = b"\x1b[6n";
        for split in 0..=request.len() {
            let input = Arc::new(Mutex::new(Vec::new()));
            let mut handle = initial_cursor(&input);
            handle(&request[..split]);
            handle(&request[split..]);
            handle(b"hello\x1b[6n");
            handle(request);
            assert_eq!(*lock_unpoisoned(&input), b"\x1b[1;1R");
        }
        let input = Arc::new(Mutex::new(Vec::new()));
        let mut handle = initial_cursor(&input);
        handle(b"\x1b[6nfollowing text");
        assert_eq!(*lock_unpoisoned(&input), b"\x1b[1;1R");
    }

    #[test]
    fn ordinary_output_and_later_queries_generate_no_input() {
        for prefix in [b"welcome".as_slice(), b"\x1b[0m", b"\x1b[5n", b"\x1b[6X"] {
            let input = Arc::new(Mutex::new(Vec::new()));
            let mut handle = initial_cursor(&input);
            handle(prefix);
            handle(b"\x1b[6n");
            assert!(lock_unpoisoned(&input).is_empty());
            assert_eq!(Arc::strong_count(&input), 1);
        }
    }

    #[test]
    fn cmd_accepts_forward_slashes_in_profile_programs_only_on_local_drives() {
        assert_eq!(program("C:/Windows/System32/cmd.exe"), r"C:\Windows\System32\cmd.exe");
        assert_eq!(program(r"Z:\tools/CMD"), r"Z:\tools\CMD");
        for raw in
            ["cmd.exe", "C:/Bin/other-cmd.exe", r"\\?\C:\tools/cmd.exe", "//server/share/cmd.exe"]
        {
            assert_eq!(program(raw), raw);
        }
    }

    #[test]
    fn cmd_uses_the_same_local_directory_and_preserves_other_programs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("space & Ω");
        std::fs::create_dir(&path).unwrap();
        let canonical = path.canonicalize().unwrap();
        for shell in ["cmd", "CMD.EXE", r"C:\Windows\System32\cmd.exe"] {
            let cwd = working_directory(shell, &canonical).unwrap();
            assert_eq!(cwd.to_str(), canonical.to_str().unwrap().strip_prefix(r"\\?\"));
            assert_eq!(cwd.canonicalize().unwrap(), canonical);
            assert_eq!(working_directory(shell, cwd).unwrap(), cwd);
        }
        assert_eq!(working_directory("other-cmd.exe", &canonical).unwrap(), canonical);
        std::fs::remove_dir(&path).unwrap();
        assert!(working_directory("cmd.exe", &canonical).is_err());
    }

    #[test]
    fn cmd_rejects_ambiguous_directories_without_rewriting_them_for_other_programs() {
        let long = format!(r"\\?\C:\{}", "Ω".repeat(257));
        for raw in [
            r"\\server\share\team",
            r"\\?\UNC\server\share\team",
            r"\\.\C:\project",
            r"\\?\C:\a\..\b",
            r"\\?\C:\a.\b",
            r"\\?\C:\a \b",
            r"\\?\C:\NUL.txt",
            r"\\?\C:\Com¹",
            r"\\?\C:\a:b",
            &long,
        ] {
            let path = Path::new(raw);
            assert!(working_directory("cmd.exe", path).is_err(), "{raw}");
            assert_eq!(working_directory("pwsh.exe", path).unwrap().as_os_str(), path.as_os_str());
        }
    }

    #[test]
    fn windows_conpty_starts_and_exits_without_user_input() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("check working directory");
        std::fs::create_dir(&cwd).unwrap();
        std::fs::write(cwd.join("fixture"), "VSR_CONPTY_READY\r\n").unwrap();
        let shell =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        let options = TerminalSpawnOptions::default()
            .with_shell(shell.to_str().unwrap())
            .with_cwd(cwd.canonicalize().unwrap())
            .with_args(["/d", "/q", "/c", "type", "fixture"]);
        let session = TerminalSession::spawn(options).expect("spawn cmd.exe");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = session.exit_status() {
                assert!(
                    status.success(),
                    "cmd.exe failed in {cwd:?}: {status:?}\n{}",
                    session.plain_text()
                );
                if session.plain_text().contains("VSR_CONPTY_READY") {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "ConPTY startup timed out: {}",
                session.plain_text()
            );
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}
