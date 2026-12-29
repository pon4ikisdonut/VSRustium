use super::*;

mod rename;

fn isolated(path: &Path) -> AppPaths {
    AppPaths::isolated(path).expect("absolute temporary root")
}

#[test]
fn profiles_keep_the_default_layout_and_never_nest() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = isolated(dir.path());
    assert_eq!(base.profile_names()?, ["Default"]);
    assert!(base.profile_source("not created").is_err());
    assert!(!base.config_dir.exists());
    assert_eq!(base.open_profile("default")?, base);
    base.ensure_dirs()?;
    fs::write(base.settings_path(), "default theme")?;
    let first = base.create_profile("Работа & 学習 🦀")?;
    let second = first.open_profile("CON")?;
    assert_eq!(second.profile_source(&first.profile_name())?, first);
    assert_eq!(second.profile_source("Default")?, base);
    assert_eq!(first.open_profile("DEFAULT")?, base);
    assert_eq!(first.profile_name(), "Работа & 学習 🦀");
    assert_eq!(first, second.open_profile(&first.profile_name())?);
    assert_eq!(second, base.open_profile("CON")?);
    assert_eq!(second.profile_names()?, ["Default", "CON", "Работа & 学習 🦀"]);
    assert!(!first.settings_path().exists());
    for path in [
        first.settings_path(),
        first.keybindings_path(),
        first.snippets_dir().join("rust.json"),
        first.extensions_dir().join("fixture"),
        first.recent_workspaces_path(),
        first.cache_dir.join("cached"),
        first.data_dir.join("sessions-v1/backup"),
    ] {
        let root = first.profile_roots().into_iter().find(|r| path.starts_with(r)).expect("root");
        let relative = path.strip_prefix(root).expect("relative");
        fs::create_dir_all(path.parent().expect("profile subdirectory"))?;
        fs::write(&path, "first")?;
        assert!(second.profile_roots().iter().all(|r| !r.join(relative).exists()));
    }
    assert_eq!(fs::read_to_string(base.settings_path())?, "default theme");
    assert_eq!(fs::read_to_string(first.settings_path())?, "first");
    Ok(())
}

#[test]
fn names_are_distinct_on_case_insensitive_volumes_and_cannot_escape() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = isolated(dir.path());
    for invalid in [
        "",
        " ",
        " default",
        "foo ",
        "--smoke-test",
        ".",
        "..",
        "a/b",
        r"a\b",
        r"C:\profile",
        "x:alt",
        "\0",
        "a\nb",
        "...",
        "\u{202e}name",
    ] {
        assert!(base.open_profile(invalid).is_err(), "{invalid:?}");
    }
    assert!(base.open_profile(&"x".repeat(MAX_BYTES + 1)).is_err());
    assert!(base.create_profile("DEFAULT").is_err());
    assert!(!base.config_dir.exists());
    let a = base.create_profile("Work")?;
    let b = base.create_profile("work")?;
    assert_ne!(a, b);
    assert_ne!(a.config_dir.canonicalize()?, b.config_dir.canonicalize()?);
    assert!(base.create_profile("work").is_err());
    let parent = base.config_dir.join(PROFILES);
    for invalid in ["zz", "123", "FF", "2e2e", "é", "Γ", &key("default")] {
        fs::create_dir(parent.join(invalid))?;
    }
    fs::write(parent.join(key("file")), "placeholder")?;
    assert_eq!(base.profile_names()?, ["Default", "Work", "work"]);
    assert!(base.open_profile("file").is_err());
    Ok(())
}

#[test]
fn creation_is_exclusive_and_existing_profile_open_is_idempotent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // Data and cache directories may coincide on Windows.
    let config = dir.path().join("roaming");
    let local = dir.path().join("local");
    let base = AppPaths::from_root_dirs(config, local.clone(), local);
    let attempts = std::thread::scope(|scope| {
        let threads =
            (0..5).map(|_| scope.spawn(|| base.create_profile("Work"))).collect::<Vec<_>>();
        threads.into_iter().filter_map(|t| t.join().expect("worker").ok()).collect::<Vec<_>>()
    });
    let profile = base.open_profile("Work")?;
    assert_eq!(attempts, [profile]);
    let orphan = base.data_dir.join(PROFILES).join(key("orphan"));
    fs::create_dir(&orphan)?;
    fs::write(orphan.join("old"), "preserve")?;
    assert!(base.create_profile("orphan").is_err());
    assert_eq!(fs::read_to_string(orphan.join("old"))?, "preserve");
    Ok(())
}

#[cfg(unix)]
#[test]
fn refuses_symlinks_for_the_registry_and_individual_profiles() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = isolated(dir.path());
    let external = tempfile::tempdir()?;
    fs::create_dir_all(&base.config_dir)?;
    let parent = base.config_dir.join(PROFILES);
    std::os::unix::fs::symlink(external.path(), &parent)?;
    assert!(base.profile_source("unsafe").is_err());
    assert!(base.open_profile("unsafe").is_err());
    assert!(base.profile_names().is_err());
    fs::remove_file(&parent)?;
    fs::create_dir(&parent)?;
    std::os::unix::fs::symlink(external.path(), parent.join(key("unsafe")))?;
    assert!(base.profile_source("unsafe").is_err());
    assert!(base.open_profile("unsafe").is_err());
    assert_eq!(base.profile_names()?, ["Default"]);
    assert_eq!(fs::read_dir(external.path())?.count(), 0);
    Ok(())
}
