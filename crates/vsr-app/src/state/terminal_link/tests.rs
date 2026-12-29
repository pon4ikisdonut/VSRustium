use super::*;
use std::fs;

#[test]
fn terminal_link_exact_paths_and_one_based_coordinates() {
    #[cfg(windows)]
    let root = Path::new(r"\\?\C:\work");
    #[cfg(not(windows))]
    let root = Path::new("/work");
    #[cfg(windows)]
    let absolute = "C:/work/src/文.txt:7:5";
    #[cfg(not(windows))]
    let absolute = "/work/src/文.txt:7:5";
    for path in ["src/文.txt:7:5", "./src/文.txt:7:5", absolute] {
        let target = Target::parse(path, root).unwrap();
        assert_eq!(target.path, root.join("src").join("文.txt"));
        assert_eq!(target.position, Position::new(6, 4));
    }
    assert_eq!(Target::parse(".gitignore", root).unwrap().position, Position::new(0, 0));
    assert_eq!(Target::parse("src/main.rs:2", root).unwrap().position, Position::new(1, 0));
    for bad in [
        "../out.txt",
        "a/../out.txt",
        "a/./main.txt",
        "file:///work/src/main.txt",
        "https://example.test/work/src/main.txt",
        "https:7:5",
        "vscode:src/main.txt",
        "/work2/a.txt",
        "//server/a.txt",
        r"\\server\work\a.txt",
        r"C:src\main.txt",
        r"\\?\C:\work\src\main.txt",
        r"C:\work2\main.txt",
        "test.txt:0",
        "test.txt:2:0",
        "test.txt:1:2:3",
        "test.txt:9999999999999",
        "test.txt:1:",
        "test.txt:abc",
        "a file.txt",
        "'file.txt'",
        "$HOME/x.txt",
        "src/main.txt;pwd",
        "src/CON.txt",
        "src/%2e%2e/a.txt",
        "file.txt:ads",
        "file.txt\0",
        "src/\u{202e}a.rs",
    ] {
        assert!(Target::parse(bad, root).is_none(), "{bad}");
    }
}

#[test]
fn terminal_link_only_reads_small_regular_utf8_files() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    fs::write(root.join("file.txt"), "🦀\n")?;
    fs::write(root.join("bad.txt"), [0xff])?;
    fs::write(root.join("binary.txt"), b"a\0b")?;
    fs::File::create(root.join("large.txt"))?.set_len(LIMIT + 1)?;
    let (bytes, snapshot) = read(&root.join("file.txt")).unwrap();
    assert_eq!(bytes, "🦀\n".as_bytes());
    assert_eq!(snapshot, FileSnapshot::capture(&root.join("file.txt"))?);
    for path in ["bad.txt", "binary.txt", "large.txt", "missing.txt", ""] {
        assert!(read(&root.join(path)).is_none());
    }
    #[cfg(unix)]
    {
        let external = tempfile::tempdir()?;
        fs::write(external.path().join("outside.txt"), "private")?;
        std::os::unix::fs::symlink(external.path(), root.join("dir"))?;
        std::os::unix::fs::symlink(external.path().join("outside.txt"), root.join("link.txt"))?;
        assert!(read(&root.join("dir/outside.txt")).is_none());
        assert!(read(&root.join("link.txt")).is_none());
        rustix::fs::mkfifoat(rustix::fs::CWD, root.join("pipe.txt"), rustix::fs::Mode::RUSR)?;
        assert!(read(&root.join("pipe.txt")).is_none());
    }
    Ok(())
}
