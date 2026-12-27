//! Install local extensions. Never invoke package scripts or extension code.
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

fn validate(stage: &Path) -> Result<ExtensionManifest> {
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
    if let Some(main) = manifest.extra.get("main") {
        let path = main.as_str().ok_or_else(|| anyhow::anyhow!("Invalid Node entry point"))?;
        if Path::new(path).extension().is_none() {
            resource(stage, &format!("{path}.js"))?;
        } else {
            resource(stage, path)?;
        }
    }
    ensure!(
        !manifest.extra.contains_key("browser") || manifest.extra.contains_key("main"),
        "Browser-only extensions are unsupported"
    );
    let c = &manifest.contributes;
    ensure!(
        manifest.extra.contains_key("main")
            || !c.themes.is_empty()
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
    Ok(manifest)
}

fn install(folder: &Path, data: &Path) -> Result<String> {
    ensure!(folder.symlink_metadata()?.is_dir(), "Choose a regular folder");
    let source = folder.canonicalize()?;
    fs::create_dir_all(data)?;
    let data = data.canonicalize()?;
    ensure!(!data.starts_with(&source), "Choose the extension folder only");
    stage_install(&data, None, |stage| {
        copy_tree(&source, stage, 0, &mut Budget { entries: 2048, bytes: 32 * 1024 * 1024 })
    })
}

fn stage_install(
    data: &Path,
    expected: Option<(&str, &str)>,
    unpack: impl FnOnce(&Path) -> Result<()>,
) -> Result<String> {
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
        unpack(&stage)?;
        let manifest = validate(&stage)?;
        let id = manifest.id();
        if let Some((wanted, version)) = expected {
            ensure!(
                id.eq_ignore_ascii_case(wanted) && manifest.version == version,
                "Downloaded package does not match the selected extension"
            );
        }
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

pub(crate) fn vsix(bytes: &[u8], data: &Path, expected: Option<(&str, &str)>) -> Result<String> {
    ensure!(bytes.len() <= 32 * 1024 * 1024, "VSIX exceeds 32 MiB");
    let mut archive = zip::ZipArchive::new(io::Cursor::new(bytes))?;
    ensure!(archive.len() <= 2048, "VSIX exceeds 2048 entries");
    stage_install(data, expected, |stage| {
        let mut remaining = 32 * 1024 * 1024u64;
        for i in 0..archive.len() {
            let entry = archive.by_index(i)?;
            let name = entry.name().trim_end_matches('/');
            ensure!(
                !name.contains(['\\', ':', '\0'])
                    && !entry.is_symlink()
                    && entry.enclosed_name().is_some(),
                "Unsafe archive entry"
            );
            for part in name.split('/') {
                ensure!(
                    !part.is_empty() && !part.ends_with(['.', ' ']) && part.len() <= 255,
                    "Invalid archive path"
                );
                let device = part.split('.').next().unwrap_or("").to_ascii_uppercase();
                ensure!(
                    !matches!(device.as_str(), "CON" | "PRN" | "NUL" | "AUX")
                        && !(device.len() == 4
                            && (device.starts_with("COM") || device.starts_with("LPT"))
                            && device.as_bytes()[3].is_ascii_digit()),
                    "Reserved filename"
                );
            }
            let Some(relative) = name.strip_prefix("extension/") else { continue };
            ensure!(
                relative.split('/').count() <= 17 && relative.len() <= 1024,
                "Archive path exceeds limits"
            );
            if entry.is_dir() {
                continue;
            }
            ensure!(entry.size() <= remaining, "Uncompressed extension exceeds 32 MiB");
            let path = stage.join(relative);
            fs::create_dir_all(path.parent().unwrap())?;
            let mut out = fs::File::create_new(path)?;
            let size = entry.size();
            let copied = io::copy(&mut entry.take(remaining + 1), &mut out)?;
            ensure!(copied == size, "Invalid VSIX entry size");
            remaining -= copied;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node_vsix(extra: Option<&str>) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("extension/package.json", options).unwrap();
        zip.write_all(
            br#"{"publisher":"demo","name":"node","version":"1.0.0","main":"./out/main"}"#,
        )
        .unwrap();
        zip.start_file("extension/out/main.js", options).unwrap();
        zip.write_all(b"throw new Error('not activated')").unwrap();
        match extra {
            Some("symlink") => zip.add_symlink("extension/link", "outside", options).unwrap(),
            Some(name) => zip.start_file(name, options).unwrap(),
            None => (),
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn vsix_checks_identity_and_stages_node_code_without_running() {
        let data = tempfile::tempdir().unwrap();
        let package = node_vsix(None);
        assert!(vsix(&package, data.path(), Some(("other.node", "1.0.0"))).is_err());
        assert!(vsix(&package, data.path(), Some(("demo.node", "2.0.0"))).is_err());
        assert_eq!(vsix(&package, data.path(), Some(("demo.node", "1.0.0"))).unwrap(), "demo.node");
        assert!(data.path().join("extensions/demo.node/out/main.js").is_file());
        assert!(vsix(&package, data.path(), None).is_err());
    }

    #[test]
    fn vsix_rejects_archive_escapes_links_and_device_names() {
        for name in [
            "extension/../escape",
            "extension/CON.txt",
            "extension/a\\b",
            "symlink",
            "extension/aux.",
        ] {
            let data = tempfile::tempdir().unwrap();
            assert!(vsix(&node_vsix(Some(name)), data.path(), None).is_err(), "{name}");
            assert_eq!(fs::read_dir(data.path().join("extensions")).unwrap().count(), 0);
            assert_eq!(fs::read_dir(data.path()).unwrap().count(), 1);
        }
    }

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
