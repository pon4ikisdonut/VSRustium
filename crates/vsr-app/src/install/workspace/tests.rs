use super::*;
use crate::install::{install_folder, toggle, uninstall};
use serde_json::json;
use vsr_core::AppPaths;
use vsr_lsp::{extensions::DISABLED_MARKER, ExtensionSource};

fn paths(base: &Path) -> AppPaths {
    AppPaths::from_root_dirs(base.join("config"), base.join("data"), base.join("cache"))
}

fn package(
    data: &Path,
    name: &str,
    version: &str,
    old: Option<&InstalledExtension>,
) -> Result<InstalledExtension> {
    let source = tempfile::tempdir()?;
    fs::write(
        source.path().join("package.json"),
        json!({
            "publisher":"Demo", "name":name, "version":version, "main":"index.js",
            "contributes": {
                "themes":[{"label":"Sample","path":"theme.json"}],
                "languages":[{"id":"demo"}],
                "commands":[{"command":"demo.test", "title":"Test"}],
                "keybindings":[{"command":"demo.test","key":"ctrl+9"}]
            }
        })
        .to_string(),
    )?;
    fs::write(source.path().join("theme.json"), "{}")?;
    fs::write(source.path().join("index.js"), "throw Error('unexpected activation');")?;
    Ok(install_folder(source.path(), data, None, old)?.package.unwrap())
}

fn assert_visibility(state: &VsrAppState, visible: bool) {
    let registry = &state.extensions;
    let ext = registry.local("demo.tools").unwrap();
    assert!(ext.enabled, "workspace changes must leave profile enablement alone");
    assert_eq!(registry.is_enabled(ext), visible);
    assert_eq!(registry.search("@enabled tools").len(), usize::from(visible));
    assert_eq!(registry.search("@disabled").len(), usize::from(!visible));
    assert_eq!(registry.search("@installed"), [ext]);
    assert_eq!(registry.all_themes().len(), usize::from(visible));
    assert_eq!(registry.all_commands().len(), usize::from(visible));
    assert_eq!(registry.all_languages().len(), usize::from(visible));
    assert_eq!(registry.all_keybindings().len(), usize::from(visible));
    assert!(state.host.commands.is_empty());
}

#[test]
fn folder_changes_restarts_and_profiles_keep_workspace_exclusions_separate() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let paths = paths(&base);
    let second = paths.create_profile("Second")?;
    let a = base.join("one/проект");
    let b = base.join("two/проект");
    fs::create_dir_all(a.join(".vscode"))?;
    fs::create_dir_all(&b)?;
    let settings = a.join(".vscode/settings.json");
    let text = r#"{"extensions.disabled":["Demo.Tools"],"extensions.enabled":["Demo.Tools"]}"#;
    fs::write(&settings, text)?;
    fs::write(a.join(FILE), "invalid profile settings in project")?;
    let ext = package(&paths.data_dir, "Tools", "1.0.0", None)?;
    package(&second.data_dir, "Tools", "1.0.0", None)?;
    let open = |root, paths| VsrAppState::new_with_paths(root, crate::LogBuffer::default(), paths);
    let mut state = open(None, paths.clone())?;
    assert!(Scope::capture(&state).is_err());
    state.open_folder(&a);
    assert_visibility(&state, true);
    let scope = Scope::capture(&state).unwrap();
    scope.toggle(&paths.data_dir, &ext, false)?;
    state.refresh_extensions();
    assert_visibility(&state, false);
    assert!(!ext.path.join(DISABLED_MARKER).exists());
    assert_eq!(fs::read_to_string(settings)?, text);
    assert_eq!(fs::read_to_string(a.join(FILE))?, "invalid profile settings in project");
    assert_eq!(read(&paths.data_dir)?, BTreeSet::from([(scope.0, "demo.tools".into())]));
    state.open_folder(&b);
    assert_visibility(&state, true);
    let file = paths.data_dir.join(FILE);
    let valid = fs::read(&file)?;
    fs::write(&file, "truncated")?;
    state.refresh_extensions();
    assert!(state.extension_scope_error.is_some());
    assert_visibility(&state, false);
    fs::write(&file, valid)?;
    state.refresh_extensions();
    assert!(state.extension_scope_error.is_none());
    assert_visibility(&state, true);
    state.open_folder(&a.join("."));
    assert_visibility(&state, false);
    drop(state);
    assert_visibility(&open(Some(a.clone()), paths)?, false);
    assert_visibility(&open(Some(a), second.clone())?, true);
    assert!(!second.data_dir.join(FILE).exists());
    Ok(())
}

#[test]
fn saved_workspace_key_ignores_folder_order_and_labels_and_rejects_unnamed_multi_root() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let paths = paths(&base);
    let a = base.join("a");
    let b = base.join("b");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    let file = base.join("one.code-workspace");
    let copy = base.join("two.code-workspace");
    let text = r#"{"folders":[{"path":"a"},{"path":"b"}],"extensions":{"enabled":["demo.tools"]}}"#;
    fs::write(&file, text)?;
    fs::write(&copy, text)?;
    let ext = package(&paths.data_dir, "Tools", "1.0.0", None)?;
    let mut state =
        VsrAppState::new_with_paths(Some(file.clone()), crate::LogBuffer::default(), paths)?;
    let scope = Scope::capture(&state).unwrap();
    scope.toggle(&state.paths.data_dir, &ext, false)?;
    state.refresh_extensions();
    assert_visibility(&state, false);
    assert_eq!(fs::read_to_string(&file)?, text);
    state.open_workspace(&copy);
    assert_visibility(&state, true);
    state.activate_folders(state.folders.clone(), None);
    assert!(Scope::capture(&state).unwrap_err().contains("Save"));
    assert_visibility(&state, true);
    state.remove_folder(&b);
    assert_visibility(&state, true);
    fs::write(&file, r#"{"folders":[{"path":"b","name":"Backend"},{"path":"a"}]}"#)?;
    state.open_workspace(&file);
    assert_eq!(Scope::capture(&state), Ok(scope));
    assert_visibility(&state, false);
    state.remove_folder(&b);
    assert_visibility(&state, false);
    state.open_folder(&a);
    assert_visibility(&state, true);
    Ok(())
}

#[test]
fn workspace_and_profile_changes_merge_preserve_updates_and_clear_only_uninstalled_ids(
) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = &temp.path().join("data");
    let a = Scope("a".repeat(64));
    let b = Scope("b".repeat(64));
    let old = package(data, "Tools", "1.0.0", None)?;
    let other = package(data, "other", "1.0.0", None)?;
    a.toggle(data, &old, false)?;
    b.toggle(data, &old, false)?;
    b.toggle(data, &other, false)?;
    assert!(a.toggle(data, &old, false).is_err(), "stale toggle");
    let upgraded = package(data, "TOOLS", "1.1.0", Some(&old))?;
    assert!(upgraded.enabled && !upgraded.path.join(DISABLED_MARKER).exists());
    assert!(a.toggle(data, &old, true).is_err(), "stale version");
    let global = toggle(data, upgraded.clone())?.package.unwrap();
    assert!(a.toggle(data, &upgraded, true).is_err(), "stale profile state");
    let upgraded = package(data, "tools", "2.0.0", Some(&global))?;
    assert!(a.toggle(data, &upgraded, true)?.contains("Still disabled"));
    assert!(!upgraded.enabled && upgraded.path.join(DISABLED_MARKER).is_file());
    assert!(a.disabled(data)?.is_empty());
    let active = toggle(data, upgraded)?.package.unwrap();
    assert!(b.disabled(data)?.contains("demo.tools"));
    a.toggle(data, &active, false)?;
    uninstall(data, &active)?;
    assert_eq!(b.disabled(data)?, BTreeSet::from(["demo.other".into()]));
    assert!(a.disabled(data)?.is_empty());
    package(data, "Tools", "1.0.0", None)?;
    assert!(!b.disabled(data)?.contains("demo.tools"));
    b.toggle(data, &other, true)?;
    assert!(!data.join(FILE).exists());
    Ok(())
}

#[test]
fn conflicts_and_invalid_workspace_settings_do_not_erase_packages_or_other_records() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = &temp.path().join("data");
    let path = data.join(FILE);
    let scope = Scope("a".repeat(64));
    let ext = package(data, "Tools", "1.0.0", None)?;
    let mut external = ext.clone();
    external.source = ExtensionSource::VsCodeReadOnly;
    assert!(scope.toggle(data, &external, false).is_err());
    scope.toggle(data, &ext, false)?;
    let before = fs::read(&path)?;
    let writer = EditorWrite::try_begin(&path)?;
    assert!(scope.toggle(data, &ext, true).is_err());
    assert!(uninstall(data, &ext).unwrap_err().to_string().contains("Previous version restored"));
    assert!(ext.path.join("package.json").is_file());
    assert_eq!(fs::read(&path)?, before);
    drop(writer);
    for bytes in
        [b"[".to_vec(), br#"[["bad","demo.tools"]]"#.to_vec(), vec![b' '; MAX_BYTES as usize + 1]]
    {
        fs::write(&path, &bytes)?;
        assert!(scope.toggle(data, &ext, true).is_err());
        assert_eq!(fs::read(&path)?, bytes);
    }
    #[cfg(unix)]
    {
        let target = data.join("other-file");
        fs::write(&target, &before)?;
        fs::remove_file(&path)?;
        fs::hard_link(&target, &path)?;
        assert!(scope.toggle(data, &ext, true).is_err());
        assert_eq!(fs::read(&target)?, before);
        fs::remove_file(&path)?;
        std::os::unix::fs::symlink(&target, &path)?;
        assert!(scope.toggle(data, &ext, true).is_err());
        assert_eq!(fs::read(&target)?, before);
        assert!(path.is_symlink());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn workspace_exclusions_require_private_directory_and_regular_private_file() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("data");
    crate::install::create_profile_dir(&data)?;
    let path = data.join(FILE);
    fs::write(&path, "[]")?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    assert!(read(&data)?.is_empty());
    fs::set_permissions(&data, fs::Permissions::from_mode(0o755))?;
    assert!(read(&data).is_err());
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    assert!(read(&data).is_err());
    fs::remove_file(&path)?;
    rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR)?;
    assert!(read(&data).is_err());
    Ok(())
}
