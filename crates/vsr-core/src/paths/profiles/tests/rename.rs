use super::*;

#[test]
fn profile_rename_preserves_roots_cli_identity_and_read_only_resolution() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let base = isolated(tmp.path());
    let empty = base.profile_list()?;
    assert!(base.rename_profile(&empty, "Default", "Moved").is_err());
    assert!(base.rename_profile(&empty, "Missing", "Moved").is_err());
    assert!(!base.config_dir.exists());
    let work = base.create_profile("Work")?;
    let other = base.create_profile("work")?;
    let clone = work.clone();
    let before = work.profile_list()?;
    fs::write(work.settings_path(), "theme")?;
    fs::write(work.keybindings_path(), "shortcuts")?;
    fs::write(work.data_dir.join("recovery"), "draft")?;
    fs::write(work.cache_dir.join("cached"), "cached")?;
    let new = "Работа & 学習 🦀";
    work.rename_profile(&before, "Work", new)?;
    assert_eq!(clone.profile_name(), new);
    assert_eq!(work.profile_storage_name(), "Work");
    assert_eq!(base.profile_names()?, ["Default", "work", new]);
    assert_eq!(base.profile_source(new)?, work);
    assert_eq!(other.open_profile(new)?, work);
    assert_eq!(base.open_profile("Work")?.profile_name(), new);
    assert!(base.profile_source("Work").is_err());
    assert!(base.create_profile("Work").is_err());
    assert!(base.create_profile(new).is_err());
    assert!(!base.config_dir.join(PROFILES).join(key(new)).exists());
    assert_eq!(fs::read_to_string(clone.settings_path())?, "theme");
    assert_eq!(fs::read_to_string(clone.keybindings_path())?, "shortcuts");
    assert_eq!(fs::read_to_string(clone.data_dir.join("recovery"))?, "draft");
    assert_eq!(fs::read_to_string(clone.cache_dir.join("cached"))?, "cached");
    let now = base.profile_list()?;
    for bad in [
        "Default",
        "DeFAult",
        "",
        new,
        "work",
        "../outside",
        "new\nname",
        "a\\b",
        "C:x",
        "-x",
        &"ю".repeat(61),
    ] {
        assert!(base.rename_profile(&now, new, bad).is_err(), "{bad:?}");
    }
    assert!(base.rename_profile(&now, "work", "Work").is_err());
    assert!(base.rename_profile(&now, "Default", "Personal").is_err());
    base.rename_profile(&now, new, "Work")?;
    assert_eq!(work.profile_list()?.names(), ["Default", "Work", "work"]);
    assert_eq!(work.profile_name(), "Work");
    Ok(())
}

#[test]
fn profile_rename_rechecks_all_labels_and_coordinates_with_publication() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let base = isolated(tmp.path());
    let first = base.create_profile("First")?;
    let second = base.create_profile("Second")?;
    let old = first.profile_list()?;
    let wrong = isolated(&tmp.path().join("other"));
    assert!(wrong.rename_profile(&old, "First", "Wrong").is_err());
    assert!(!wrong.config_dir.exists());
    second.rename_profile(&old, "Second", "Updated")?;
    assert!(first.rename_profile(&old, "First", "Also updated").is_err());
    let snapshot = base.profile_list()?;
    base.create_profile_with("Third", |target| {
        assert!(base.rename_profile(&snapshot, "First", "Third").is_err());
        assert!(base.open_profile("Other").is_err());
        make_dir(target, true)
    })?;
    assert!(first.rename_profile(&snapshot, "First", "New").is_err());
    assert_eq!(base.profile_names()?, ["Default", "First", "Third", "Updated"]);
    let snapshot = base.profile_list()?;
    let winners = std::thread::scope(|scope| {
        let a = scope.spawn(|| first.rename_profile(&snapshot, "First", "Shared"));
        let b = scope.spawn(|| second.rename_profile(&snapshot, "Updated", "Shared"));
        [a, b].into_iter().filter_map(|t| t.join().expect("worker").ok()).count()
    });
    assert_eq!(winners, 1);
    assert_eq!(base.profile_names()?.iter().filter(|n| n.as_str() == "Shared").count(), 1);
    Ok(())
}

#[test]
fn profile_rename_does_not_replace_unknown_metadata_or_initialize_legacy_profiles() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let base = isolated(tmp.path());
    let parent = base.config_dir.join(PROFILES);
    let dir = parent.join(key("Legacy"));
    fs::create_dir_all(&dir)?;
    let list = base.profile_list()?;
    assert_eq!(list.names(), ["Default", "Legacy"]);
    assert_eq!(base.profile_source("Legacy")?.config_dir, dir);
    assert_eq!(fs::read_dir(&parent)?.count(), 1);
    assert_eq!(fs::read_dir(&dir)?.count(), 0);
    assert!(!base.data_dir.exists());
    let label = dir.join("profile-name.v1");
    fs::write(&label, "unrecognized")?;
    assert!(base.profile_names().is_err());
    assert!(base.rename_profile(&list, "Legacy", "Next").is_err());
    assert_eq!(fs::read_to_string(&label)?, "unrecognized");
    Ok(())
}

#[cfg(unix)]
#[test]
fn profile_rename_refuses_linked_labels_and_lock() -> Result<()> {
    use std::os::unix::fs::symlink;
    for lock in [false, true] {
        let tmp = tempfile::tempdir()?;
        let base = isolated(tmp.path());
        let parent = base.config_dir.join(PROFILES);
        let dir = parent.join(key("Legacy"));
        fs::create_dir_all(&dir)?;
        let list = base.profile_list()?;
        let outside = tmp.path().join("outside");
        fs::write(&outside, "unchanged")?;
        symlink(
            &outside,
            if lock { parent.join(".names.lock") } else { dir.join("profile-name.v1") },
        )?;
        assert!(base.rename_profile(&list, "Legacy", "Renamed").is_err());
        assert!(base.create_profile("New").is_err());
        assert_eq!(fs::read_to_string(outside)?, "unchanged");
    }
    Ok(())
}
