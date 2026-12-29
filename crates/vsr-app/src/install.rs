//! Stage validated packages. Never invoke package scripts or extension code.
pub(crate) mod dependencies;
mod lifecycle;
pub(crate) mod workspace;
pub(crate) use lifecycle::{lock_for_host, managed, newer, toggle, uninstall, Change, PackageLock};

use crate::{file_access::open_regular, VsrAppState};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::{
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};
use vsr_lsp::{extensions::DISABLED_MARKER, ExtensionManifest, InstalledExtension};

const MAX_MANIFEST: u64 = 1024 * 1024;
pub(crate) const MAX_PACKAGE: u64 = 32 * 1024 * 1024;

pub(crate) fn pick(state: &mut VsrAppState, ctx: &egui::Context) {
    let Some(folder) =
        rfd::FileDialog::new().set_title("Install Extension from Folder").pick_folder()
    else {
        return;
    };
    crate::marketplace::review_folder(state, ctx, folder);
}

pub(crate) fn create_profile_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    regular_dir(path)
}

fn regular_dir(folder: &Path) -> Result<()> {
    ensure!(
        crate::file_access::regular(&folder.symlink_metadata()?, true),
        "Choose a regular folder"
    );
    Ok(())
}

fn reserved(name: &str) -> bool {
    let device = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    matches!(device.as_str(), "CON" | "PRN" | "NUL" | "AUX" | "CONIN$" | "CONOUT$")
        || (device.len() == 4
            && (device.starts_with("COM") || device.starts_with("LPT"))
            && device.as_bytes()[3].is_ascii_digit())
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.split_once('.').is_some_and(|(publisher, name)| {
        !reserved(publisher)
            && [publisher, name].iter().all(|part| {
                !part.is_empty()
                    && part.len() <= 100
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
    })
}

fn parse_manifest(mut input: impl Read) -> Result<ExtensionManifest> {
    let mut json = String::new();
    input.by_ref().take(MAX_MANIFEST + 1).read_to_string(&mut json)?;
    ensure!(json.len() as u64 <= MAX_MANIFEST, "Manifest exceeds 1 MiB");
    let manifest = ExtensionManifest::parse_str(&json)?;
    ensure!(
        !manifest.publisher.is_empty() && valid_id(&manifest.id()),
        "Invalid publisher or extension name"
    );
    ensure!(
        !manifest.version.trim().is_empty()
            && manifest.version.len() <= 100
            && !manifest.version.contains(char::is_control),
        "Missing or invalid extension version"
    );
    Ok(manifest)
}

pub(crate) fn read_manifest(folder: &Path) -> Result<ExtensionManifest> {
    regular_dir(folder)?;
    let package = folder.join("package.json");
    parse_manifest(open_regular(&package)?)
}

pub(crate) fn read_vsix(path: &Path) -> Result<(ExtensionManifest, Vec<u8>)> {
    let mut bytes = Vec::new();
    open_regular(path)?.take(MAX_PACKAGE + 1).read_to_end(&mut bytes)?;
    let manifest = {
        let mut archive = archive(&bytes)?;
        let entry =
            archive.by_name("extension/package.json").context("Missing extension/package.json")?;
        ensure!(entry.is_file() && entry.size() <= MAX_MANIFEST, "Invalid VSIX manifest");
        parse_manifest(entry)?
    };
    dependencies::Declarations::read(&manifest)?;
    Ok((manifest, bytes))
}

// Relative paths, empty directories, and the exact bytes behind the review dialog.
#[derive(Default, PartialEq, Eq)]
pub(crate) struct FolderIdentity(BTreeMap<PathBuf, Option<[u8; 32]>>);

impl FolderIdentity {
    pub(crate) fn file_digest(&self, relative: &Path) -> Option<[u8; 32]> {
        self.0.get(relative).copied().flatten()
    }
}

struct FolderScan {
    identity: FolderIdentity,
    manifest: Option<ExtensionManifest>,
    remaining: u64,
}

pub(crate) fn read_folder(folder: &Path) -> Result<(ExtensionManifest, FolderIdentity)> {
    regular_dir(folder)?;
    scan_folder(&folder.canonicalize()?, None)
}

fn scan_folder(source: &Path, stage: Option<&Path>) -> Result<(ExtensionManifest, FolderIdentity)> {
    let mut scan =
        FolderScan { identity: FolderIdentity::default(), manifest: None, remaining: MAX_PACKAGE };
    scan_tree(source, Path::new(""), stage, 0, &mut scan)?;
    Ok((scan.manifest.context("Missing package.json")?, scan.identity))
}

fn scan_tree(
    root: &Path,
    relative: &Path,
    stage: Option<&Path>,
    depth: usize,
    scan: &mut FolderScan,
) -> Result<()> {
    use std::io::Write;
    ensure!(depth <= 16, "Too many nested folders");
    let source = if depth == 0 { root.to_owned() } else { root.join(relative) };
    regular_dir(&source)?;
    ensure!(source.canonicalize()? == source, "Extension folder changed");
    for item in fs::read_dir(source)? {
        ensure!(scan.identity.0.len() < 2048, "Extension exceeds 2048 entries");
        let item = item?;
        let path = item.path();
        let kind = item.file_type()?;
        let name = item.file_name();
        let entry = relative.join(&name);
        ensure!(
            depth > 0 || !name.to_string_lossy().eq_ignore_ascii_case(DISABLED_MARKER),
            "Reserved extension metadata"
        );
        ensure!(!scan.identity.0.contains_key(&entry), "Duplicate extension entry");
        if kind.is_dir() {
            if let Some(stage) = stage {
                fs::create_dir(stage.join(&entry))?;
            }
            scan.identity.0.insert(entry.clone(), None);
            scan_tree(root, &entry, stage, depth + 1, scan)?;
        } else {
            ensure!(kind.is_file(), "Only regular files and folders are allowed");
            let mut bytes = Vec::new();
            open_regular(&path)?.take(scan.remaining + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 <= scan.remaining, "Extension exceeds 32 MiB");
            scan.remaining -= bytes.len() as u64;
            if depth == 0 && name == "package.json" {
                scan.manifest = Some(parse_manifest(bytes.as_slice())?);
            }
            if let Some(stage) = stage {
                fs::File::create_new(stage.join(&entry))?.write_all(&bytes)?;
            }
            scan.identity.0.insert(entry, Some(Sha256::digest(&bytes).into()));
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
    let manifest = read_manifest(stage)?;
    let references = dependencies::Declarations::read(&manifest)?;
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
            || !references.pack.is_empty()
            || !c.themes.is_empty()
            || !c.grammars.is_empty()
            || !c.snippets.is_empty()
            || !c.languages.is_empty(),
        "No declarative resources or extension pack members found"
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
            path = resource(path.parent().context("Missing theme folder")?, include)?;
        }
        verified.extend(chain);
    }
    Ok(manifest)
}

#[cfg(test)]
pub(crate) fn install_folder(
    folder: &Path,
    data: &Path,
    expected: Option<(&str, &str)>,
    current: Option<&InstalledExtension>,
) -> Result<Change> {
    let (_, identity) = read_folder(folder)?;
    install_reviewed_folder(&identity, folder, data, expected, current)
}

pub(crate) fn install_reviewed_folder(
    reviewed: &FolderIdentity,
    folder: &Path,
    data: &Path,
    expected: Option<(&str, &str)>,
    current: Option<&InstalledExtension>,
) -> Result<Change> {
    regular_dir(folder)?;
    let source = folder.canonicalize()?;
    create_profile_dir(data)?;
    let root = data.canonicalize()?;
    ensure!(
        !root.starts_with(&source) && !source.starts_with(root.join("extensions")),
        "Choose the extension source folder outside the registry"
    );
    stage_install(data, expected, current, |stage| {
        let (_, actual) = scan_folder(&source, Some(stage))?;
        ensure!(&actual == reviewed, "Extension files changed. Review the folder again.");
        Ok(())
    })
}

fn stage_install(
    data: &Path,
    expected: Option<(&str, &str)>,
    current: Option<&InstalledExtension>,
    unpack: impl FnOnce(&Path) -> Result<()>,
) -> Result<Change> {
    let registry = data.join("extensions");
    create_profile_dir(&registry)?;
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
                "Package does not match the selected extension and version"
            );
        }
        lifecycle::commit(data, &stage, manifest, current)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(stage);
    }
    result
}

fn archive(bytes: &[u8]) -> Result<zip::ZipArchive<io::Cursor<&[u8]>>> {
    ensure!(bytes.len() as u64 <= MAX_PACKAGE, "VSIX exceeds 32 MiB");
    let archive = zip::ZipArchive::new(io::Cursor::new(bytes))?;
    ensure!(archive.len() <= 2048, "VSIX exceeds 2048 entries");
    Ok(archive)
}

pub(crate) fn install_vsix(
    bytes: &[u8],
    data: &Path,
    expected: Option<(&str, &str)>,
    current: Option<&InstalledExtension>,
) -> Result<Change> {
    let mut archive = archive(bytes)?;
    stage_install(data, expected, current, |stage| {
        let mut remaining = MAX_PACKAGE;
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
                ensure!(!reserved(part), "Reserved filename");
            }
            let Some(relative) = name.strip_prefix("extension/") else { continue };
            ensure!(
                !relative
                    .split('/')
                    .next()
                    .is_some_and(|part| part.eq_ignore_ascii_case(DISABLED_MARKER)),
                "Reserved extension metadata"
            );
            ensure!(
                relative.split('/').count() <= 17 && relative.len() <= 1024,
                "Archive path exceeds limits"
            );
            if entry.is_dir() {
                continue;
            }
            ensure!(entry.size() <= remaining, "Uncompressed extension exceeds 32 MiB");
            let path = stage.join(relative);
            fs::create_dir_all(path.parent().context("Missing archive entry folder")?)?;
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
    use vsr_lsp::{ExtensionRegistry, ExtensionSource};

    fn install(folder: &Path, data: &Path) -> Result<String> {
        install_folder(folder, data, None, None).map(|result| result.id)
    }

    fn vsix(bytes: &[u8], data: &Path, expected: Option<(&str, &str)>) -> Result<String> {
        install_vsix(bytes, data, expected, None).map(|result| result.id)
    }

    fn node_vsix(extra: Option<&str>) -> Vec<u8> {
        versioned_vsix(extra, "1.0.0")
    }
    fn versioned_vsix(extra: Option<&str>, version: &str) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("extension/package.json", options).unwrap();
        zip.write_all(
            serde_json::json!({"publisher":"demo","name":"node","version":version,"main":"./out/main"}).to_string().as_bytes(),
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
    fn pure_pack_vsix_installs_only_the_reviewed_package_and_rejects_bad_references() {
        use std::io::Write;
        let data = tempfile::tempdir().unwrap();
        let root = data.path();
        let file = root.join("bundle.vsix");
        let bundle = |id: &str| {
            let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
            zip.start_file("extension/package.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            let manifest = serde_json::json!({
                "name":"bundle", "publisher":"demo", "version":"1.0.0",
                "extensionPack":[id, "demo.second"],
            });
            zip.write_all(manifest.to_string().as_bytes()).unwrap();
            zip.finish().unwrap().into_inner()
        };
        let malformed = bundle("../invalid");
        fs::write(&file, &malformed).unwrap();
        assert!(read_vsix(&file).is_err());
        assert!(vsix(&malformed, root, None).is_err());
        fs::write(&file, bundle("demo.first")).unwrap();
        let (manifest, bytes) = read_vsix(&file).unwrap();
        assert_eq!(
            dependencies::Declarations::read(&manifest).unwrap().pack,
            ["demo.first", "demo.second"]
        );
        assert_eq!(vsix(&bytes, root, Some(("demo.bundle", "1.0.0"))).unwrap(), "demo.bundle");
        assert!(root.join("extensions/demo.bundle/package.json").is_file());
        assert_eq!(fs::read_dir(root.join("extensions")).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn vsix_input_must_be_a_regular_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let input = dir.path().join("input.vsix");
        let archive = dir.path().join("real.vsix");
        fs::write(&archive, node_vsix(None))?;
        read_vsix(&archive)?;
        std::os::unix::fs::symlink(&archive, &input)?;
        assert!(read_vsix(&input).is_err());
        fs::remove_file(&input)?;
        rustix::fs::mkfifoat(rustix::fs::CWD, &input, rustix::fs::Mode::RUSR)?;
        assert!(read_vsix(&input).is_err());
        Ok(())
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
            "extension/.vsrustium-disabled",
            "extension/.VSRUSTIUM-DISABLED/file",
        ] {
            let data = tempfile::tempdir().unwrap();
            assert!(vsix(&node_vsix(Some(name)), data.path(), None).is_err(), "{name}");
            assert_eq!(fs::read_dir(data.path().join("extensions")).unwrap().count(), 0);
            assert_eq!(fs::read_dir(data.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn vsix_lifecycle_keeps_disabled_state_and_guards_running_hosts() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path();
        let archive = root.join("source.vsix");
        fs::write(&archive, node_vsix(None)).unwrap();
        let (manifest, package) = read_vsix(&archive).unwrap();
        assert_eq!(manifest.id(), "demo.node");
        let installed = install_vsix(&package, root, None, None).unwrap().package.unwrap();
        let v2 = versioned_vsix(None, "2.0.0");
        let first = lock_for_host(root, &installed.path).unwrap().unwrap();
        let second = lock_for_host(root, &installed.path).unwrap().unwrap();
        assert!(toggle(root, installed.clone()).is_err());
        assert!(install_vsix(&v2, root, None, Some(&installed)).is_err());
        drop(first);
        assert!(uninstall(root, &installed).is_err());
        drop(second);

        let disabled = toggle(root, installed.clone()).unwrap().package.unwrap();
        assert!(!disabled.enabled);
        assert!(lock_for_host(root, &installed.path).is_err());
        assert!(uninstall(root, &installed).is_err());
        let upgraded = install_vsix(&v2, root, Some(("demo.node", "2.0.0")), Some(&disabled))
            .unwrap()
            .package
            .unwrap();
        assert_eq!(upgraded.manifest.version, "2.0.0");
        assert!(!upgraded.enabled);
        assert!(uninstall(root, &disabled).is_err());
        assert!(lock_for_host(root, &upgraded.path).is_err());
        let mut registry = ExtensionRegistry::new();
        registry.scan_dir(&root.join("extensions"), ExtensionSource::VsRustium).unwrap();
        assert_eq!(registry.search("@disabled"), [&upgraded]);
        let enabled = toggle(root, upgraded).unwrap().package.unwrap();
        assert!(enabled.enabled);
        assert!(lock_for_host(root, &enabled.path).unwrap().is_some());
        assert!(install_vsix(&package, root, None, Some(&enabled)).is_err());
        assert_eq!(read_manifest(&enabled.path).unwrap().version, "2.0.0");
        assert!(uninstall(root, &enabled).unwrap().package.is_none());
        assert!(!enabled.path.exists());
        assert!(archive.is_file());
    }

    #[test]
    fn vsix_invalid_upgrade_and_wrong_identity_leave_existing_files_intact() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path();
        let installed = install_vsix(&node_vsix(None), root, None, None).unwrap().package.unwrap();
        for bytes in
            [versioned_vsix(Some("extension/../escape"), "2.0.0"), versioned_vsix(None, "3.0.0")]
        {
            assert!(
                install_vsix(&bytes, root, Some(("demo.node", "2.0.0")), Some(&installed)).is_err()
            );
            assert_eq!(read_manifest(&installed.path).unwrap(), installed.manifest);
            assert!(installed.path.join("out/main.js").is_file());
        }
        let folder = sample();
        assert!(install_folder(folder.path(), root, None, Some(&installed)).is_err());
        assert!(lock_for_host(root, &installed.path).unwrap().is_some());
    }

    #[test]
    fn read_only_or_unowned_paths_cannot_be_changed() {
        let folder = sample();
        let data = tempfile::tempdir().unwrap();
        let root = data.path();
        let mut ext = install_folder(folder.path(), root, None, None).unwrap().package.unwrap();
        ext.source = ExtensionSource::VsCodeReadOnly;
        assert!(!managed(root, &ext));
        assert!(toggle(root, ext.clone()).is_err());
        assert!(uninstall(root, &ext).is_err());
        assert!(ext.path.is_dir());
        ext.source = ExtensionSource::VsRustium;
        ext.path = folder.path().to_owned();
        assert!(uninstall(root, &ext).is_err());
        assert!(toggle(root, ext).is_err());
        assert!(folder.path().join("theme.json").is_file());
        assert!(lock_for_host(root, folder.path()).unwrap().is_none());
    }

    fn sample() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("package.json"),r#"{"publisher":"demo","name":"blue","version":"1.0.0","contributes":{"themes":[{"label":"Blue","path":"./theme.json"}]}}"#).unwrap();
        fs::write(root.path().join("theme.json"), "{}").unwrap();
        root
    }
    #[test]
    fn folder_review_covers_resources_dependencies_and_empty_directories() -> Result<()> {
        let folder = sample();
        let root = folder.path();
        let data = tempfile::tempdir()?;
        let (_, identity) = read_folder(root)?;
        let install = || {
            install_reviewed_folder(
                &identity,
                root,
                data.path(),
                Some(("demo.blue", "1.0.0")),
                None,
            )
        };
        let theme = root.join("theme.json");
        fs::write(&theme, "[]")?;
        assert!(install().is_err());
        fs::write(&theme, "{}")?;
        let manifest = root.join("package.json");
        let original = fs::read(&manifest)?;
        let mut changed: serde_json::Value = serde_json::from_slice(&original)?;
        changed["extensionDependencies"] = serde_json::json!(["demo.other"]);
        fs::write(&manifest, changed.to_string())?;
        assert!(install().is_err());
        fs::write(&manifest, original)?;
        fs::create_dir(root.join("extra"))?;
        assert!(install().is_err());
        fs::remove_dir(root.join("extra"))?;
        assert_eq!(install()?.id, "demo.blue");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn folder_review_rejects_linked_resources() -> Result<()> {
        let folder = sample();
        let root = folder.path();
        let data = tempfile::tempdir()?;
        let (_, identity) = read_folder(root)?;
        let theme = root.join("theme.json");
        let other = data.path().join("other");
        fs::write(&other, "{}")?;
        fs::remove_file(&theme)?;
        std::os::unix::fs::symlink(other, &theme)?;
        assert!(open_regular(&theme).is_err());
        assert!(read_folder(root).is_err());
        assert!(install_reviewed_folder(&identity, root, data.path(), None, None).is_err());
        Ok(())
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
