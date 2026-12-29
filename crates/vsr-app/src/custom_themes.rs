//! Persist a standalone VS Code color theme as a local declarative extension.
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use vsr_config::{builtin_themes, load_theme_from_json, parse_jsonc_value};
use vsr_core::NotificationLevel;
use vsr_lsp::ExtensionRegistry;

use crate::VsrAppState;

const MAX_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) fn pick(state: &mut VsrAppState) -> Option<String> {
    let source = rfd::FileDialog::new()
        .set_title("Import Color Theme")
        .add_filter("VS Code color theme", &["json", "jsonc"])
        .pick_file()?;
    match import(&source, &state.paths.data_dir, &state.extensions) {
        Ok(label) => {
            state.refresh_extensions();
            Some(label)
        }
        Err(error) => {
            state.toast(NotificationLevel::Error, format!("Cannot import theme: {error:#}"));
            None
        }
    }
}

fn import(source: &Path, data: &Path, existing: &ExtensionRegistry) -> Result<String> {
    let mut buffer = String::new();
    crate::file_access::open_regular(source)?.take(MAX_BYTES + 1).read_to_string(&mut buffer)?;
    ensure!(buffer.len() <= MAX_BYTES as usize, "Theme exceeds 4 MiB");
    let text = buffer.trim_start_matches('\u{feff}');
    let value = parse_jsonc_value(text)?;
    ensure!(value.get("include").is_none(), "Choose a self-contained theme without includes");
    ensure!(
        ["colors", "tokenColors", "semanticTokenColors"].iter().any(|key| match &value[key] {
            Value::Object(map) => !map.is_empty(),
            Value::Array(items) => !items.is_empty(),
            _ => false,
        }),
        "Expected a VS Code color theme"
    );
    fn valid_hex_strings(value: &Value) -> bool {
        match value {
            Value::String(s) => !s.trim_start().starts_with('#') || s.is_ascii(),
            Value::Array(values) => values.iter().all(valid_hex_strings),
            Value::Object(map) => map.values().all(valid_hex_strings),
            _ => true,
        }
    }
    ensure!(valid_hex_strings(&value), "Invalid color");
    load_theme_from_json(text).context("Invalid theme")?;
    let label = value
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| source.file_stem()?.to_str().map(str::trim))
        .context("Missing theme name")?;
    ensure!(
        !label.is_empty() && label.len() <= 256 && !label.contains(char::is_control),
        "Invalid theme name"
    );
    let key = label.to_lowercase();
    ensure!(
        !builtin_themes()
            .iter()
            .any(|t| t.name.to_lowercase() == key || t.id.to_lowercase() == key)
            && !existing.all_themes().iter().any(|(_, t)| t.label.trim().to_lowercase() == key),
        "Theme already exists: {label}"
    );

    // Keep user-provided labels out of filesystem paths. This stable slug also
    // prevents a second import of the same label before the next registry scan.
    let slug = key
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
    let name = format!("theme-{slug:016x}");
    let manifest = json!({
        "name": name, "publisher": "local", "version":"1.0.0", "displayName": label,
        "categories": ["Themes"],
        "contributes":{"themes":[{"label":label,"path":"./theme.json"}]}
    });

    let extensions = data.join("extensions");
    crate::install::create_profile_dir(&extensions)?;
    crate::file_access::private(&extensions.symlink_metadata()?)?;
    let destination = extensions.join(format!("local.{name}"));
    fs::create_dir(&destination).context("Theme already installed or destination unavailable")?;
    // The registry only discovers a folder once package.json exists.
    let result = (|| -> Result<()> {
        fs::File::create_new(destination.join("theme.json"))?.write_all(text.as_bytes())?;
        let temporary = destination.join("package.tmp");
        fs::File::create_new(&temporary)?.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
        fs::rename(temporary, destination.join("package.json"))?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&destination);
        return Err(error);
    }
    Ok(label.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_lsp::ExtensionSource;

    #[cfg(unix)]
    #[test]
    fn theme_import_requires_a_regular_source_and_private_registry() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        let source = root.path().join("example.json");
        let registry = ExtensionRegistry::new();
        rustix::fs::mkfifoat(rustix::fs::CWD, &source, rustix::fs::Mode::RUSR)?;
        assert!(import(&source, root.path(), &registry).is_err());
        fs::remove_file(&source)?;
        fs::write(&source, r##"{"colors":{"editor.background":"#ffffff"}}"##)?;
        let extensions = root.path().join("extensions");
        fs::create_dir(&extensions)?;
        fs::set_permissions(&extensions, fs::Permissions::from_mode(0o755))?;
        assert!(import(&source, root.path(), &registry).is_err());
        assert_eq!(fs::read_dir(&extensions)?.count(), 0);
        Ok(())
    }

    #[test]
    fn standalone_theme_survives_source_removal_and_rescan() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Snow.jsonc");
        let text = r##"{// theme
            "type":"light", "colors":{"editor.background":"#ffffff",},
        }"##;
        fs::write(&path, text).unwrap();
        let mut registry = ExtensionRegistry::new();
        assert_eq!(import(&path, root.path(), &registry).unwrap(), "Snow");
        assert!(import(&path, root.path(), &registry).is_err());
        fs::remove_file(&path).unwrap();
        registry.scan_dir(&root.path().join("extensions"), ExtensionSource::VsRustium).unwrap();
        let (ext, entry) = registry.all_themes()[0];
        assert_eq!(entry.label, "Snow");
        let loaded = vsr_config::load_extension_theme(&ext.path, entry.path.as_ref()).unwrap();
        assert_eq!(loaded.raw_colors["editor.background"], "#ffffff");
        fs::write(&path, r##"{"name":"sNow","colors":{"editor.background":"#000000"}}"##).unwrap();
        assert!(import(&path, root.path(), &registry).is_err());
    }

    #[test]
    fn refuses_external_references_invalid_input_and_builtin_names() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("test.json");
        for text in [
            "bad",
            "{}",
            r##"{"include":"../outside.json","colors":{"x":"#fff"}}"##,
            r##"{"name":"Default Dark Modern","colors":{"x":"#fff"}}"##,
            r#"{"tokenColors":"outside.tmTheme"}"#,
            r##"{"colors":{"editor.background":"#猫"}}"##,
        ] {
            fs::write(&path, text).unwrap();
            assert!(import(&path, root.path(), &ExtensionRegistry::new()).is_err());
        }
        assert!(!root.path().join("extensions").exists());
    }
}
