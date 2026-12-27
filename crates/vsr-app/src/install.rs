//! Install data-only extensions. Never invoke package scripts or extension code.
use crate::VsrAppState;
use anyhow::{ensure, Result};
use std::{
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};
use vsr_core::NotificationLevel;
use vsr_lsp::{ExtensionManifest, ExtensionRegistry, ExtensionSource};

pub(crate) fn pick(state: &mut VsrAppState) {
    let Some(folder) =
        rfd::FileDialog::new().set_title("Install Extension from Folder").pick_folder()
    else {
        return;
    };
    match install(&folder, &state.paths.data_dir) {
        Ok(id) => {
            state.refresh_extensions();
            state.extensions_query.clear();
            state.extensions_selected_id = Some(id.clone());
            state.toast(NotificationLevel::Info, format!("Installed {id}"));
        }
        Err(err) => {
            state.toast(NotificationLevel::Error, format!("Cannot install extension: {err}"))
        }
    }
}

struct Budget {
    entries: usize,
    bytes: u64,
}

fn copy_tree(source: &Path, dest: &Path, depth: usize, budget: &mut Budget) -> Result<()> {
    ensure!(depth <= 16, "Too many nested folders");
    for item in fs::read_dir(source)? {
        ensure!(budget.entries > 0, "Extension exceeds 2048 entries");
        budget.entries -= 1;
        let item = item?;
        let path = item.path();
        let kind = item.file_type()?;
        let out = dest.join(item.file_name());
        if kind.is_dir() {
            fs::create_dir(&out)?;
            copy_tree(&path, &out, depth + 1, budget)?;
        } else {
            ensure!(kind.is_file(), "Only regular files and folders are allowed");
            let mut input = fs::File::open(&path)?.take(budget.bytes + 1);
            let mut file = fs::File::create_new(out)?;
            let n = io::copy(&mut input, &mut file)?;
            ensure!(n <= budget.bytes, "Extension exceeds 32 MiB");
            budget.bytes -= n;
        }
    }
    Ok(())
}

fn resource(folder: &Path, name: &str) -> Result<PathBuf> {
    let path = Path::new(name);
    ensure!(
        !name.contains(['\\', ':'])
            && path.components().all(|c| matches!(c, Component::CurDir | Component::Normal(_))),
        "Unsafe extension path {name}"
    );
    let target = folder.join(path);
    ensure!(target.is_file(), "Missing resource {name}");
    Ok(target)
}

fn validate(stage: &Path) -> Result<String> {
    let package = stage.join("package.json");
    ensure!(package.metadata()?.len() <= 1024 * 1024, "Manifest exceeds 1 MiB");
    let manifest = ExtensionManifest::from_file(&package)?;
    for part in [&manifest.publisher, &manifest.name] {
        ensure!(
            !part.is_empty()
                && part.len() <= 100
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "Invalid publisher or extension name"
        );
    }
    ensure!(!manifest.version.trim().is_empty(), "Missing extension version");
    ensure!(
        !manifest.extra.contains_key("main") && !manifest.extra.contains_key("browser"),
        "Only declarative extensions are supported"
    );
    let c = &manifest.contributes;
    ensure!(
        !c.themes.is_empty()
            || !c.grammars.is_empty()
            || !c.snippets.is_empty()
            || !c.languages.is_empty(),
        "No declarative resources found"
    );
    for path in c
        .grammars
        .iter()
        .map(|g| &g.path)
        .chain(c.snippets.iter().map(|s| &s.path))
        .chain(c.languages.iter().filter_map(|l| l.configuration.as_ref()))
    {
        resource(stage, path)?;
    }
    let mut verified = std::collections::HashSet::new();
    for theme in &c.themes {
        let mut path = resource(stage, &theme.path)?;
        let mut chain = Vec::new();
        while !verified.contains(&path) {
            ensure!(chain.len() < 16 && !chain.contains(&path), "Invalid theme include chain");
            let json = vsr_config::parse_jsonc_value(&fs::read_to_string(&path)?)?;
            chain.push(path.clone());
            let Some(include) = json.get("include").and_then(|v| v.as_str()) else { break };
            path = resource(path.parent().unwrap(), include)?;
        }
        verified.extend(chain);
    }
    Ok(manifest.id())
}

fn install(folder: &Path, data: &Path) -> Result<String> {
    ensure!(folder.symlink_metadata()?.is_dir(), "Choose a regular folder");
    let source = folder.canonicalize()?;
    fs::create_dir_all(data)?;
    let data = data.canonicalize()?;
    ensure!(!data.starts_with(&source), "Choose the extension folder only");
    let registry = data.join("extensions");
    fs::create_dir_all(&registry)?;
    ensure!(registry.symlink_metadata()?.is_dir(), "Invalid extensions directory");
    let stage = data.join(format!(
        ".extension-stage-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    fs::create_dir(&stage)?;
    let result = (|| {
        copy_tree(&source, &stage, 0, &mut Budget { entries: 2048, bytes: 32 * 1024 * 1024 })?;
        let id = validate(&stage)?;
        let mut existing = ExtensionRegistry::new();
        existing.scan_dir(&registry, ExtensionSource::VsRustium)?;
        let dest = registry.join(&id);
        ensure!(
            matches!(dest.symlink_metadata(),Err(e) if e.kind()==io::ErrorKind::NotFound)
                && !existing.extensions().iter().any(|e| e.id.eq_ignore_ascii_case(&id)),
            "{id} already exists"
        );
        fs::rename(&stage, dest)?;
        Ok(id)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(stage);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("package.json"),r#"{"publisher":"demo","name":"blue","version":"1.0.0","contributes":{"themes":[{"label":"Blue","path":"./theme.json"}]}}"#).unwrap();
        fs::write(root.path().join("theme.json"), "{}").unwrap();
        root
    }
    #[test]
    fn install_once() {
        let folder = sample();
        let data = tempfile::tempdir().unwrap();
        assert_eq!(install(folder.path(), data.path()).unwrap(), "demo.blue");
        fs::write(folder.path().join("theme.json"), "{ }").unwrap();
        assert!(install(folder.path(), data.path()).is_err());
        assert_eq!(
            fs::read_to_string(data.path().join("extensions/demo.blue/theme.json")).unwrap(),
            "{}"
        );
    }
    #[test]
    fn rejects_escape_and_cleans_stage() {
        let folder = sample();
        let data = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("theme.json"), r#"{"include":"../outside.json"}"#).unwrap();
        assert!(install(folder.path(), data.path()).is_err());
        assert_eq!(fs::read_dir(data.path()).unwrap().count(), 1);
        assert_eq!(fs::read_dir(data.path().join("extensions")).unwrap().count(), 0);
    }
    #[test]
    fn rejects_invalid_id_and_entrypoints() {
        let folder = sample();
        let package = folder.path().join("package.json");
        let original: serde_json::Value =
            serde_json::from_slice(&fs::read(&package).unwrap()).unwrap();
        for (key, value) in [
            ("publisher", "../bad"),
            ("name", "bad/name"),
            ("main", "run.js"),
            ("browser", "run.js"),
        ] {
            let mut manifest = original.clone();
            manifest[key] = value.into();
            fs::write(&package, manifest.to_string()).unwrap();
            assert!(validate(folder.path()).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_link() {
        let folder = sample();
        let data = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("theme.json", folder.path().join("alias")).unwrap();
        assert!(install(folder.path(), data.path()).is_err());
    }
}
