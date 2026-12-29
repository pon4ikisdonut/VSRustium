use super::*;
use crate::install;
use serde_json::json;
use std::io::{Cursor, Write};

// Relevant fields from /api/v2/-/query and /api/.../universal/6.7.0.
fn theme() -> Value {
    json!({
        "namespace":"GitHub", "name":"github-vscode-theme", "version":"6.7.0",
        "preRelease":false, "preview":false, "downloadable":true,
        "targetPlatform":"universal",
        "url":"https://open-vsx.org/api/GitHub/github-vscode-theme/universal/6.7.0",
        "files":{
            "download":"https://open-vsx.org/api/GitHub/github-vscode-theme/6.7.0/file/GitHub.github-vscode-theme-6.7.0.vsix",
            "sha256":"https://open-vsx.org/api/GitHub/github-vscode-theme/6.7.0/file/GitHub.github-vscode-theme-6.7.0.sha256"
        }
    })
}

pub(in crate::marketplace) fn release() -> Release {
    Release::parse(&theme(), "github.github-vscode-theme", None).unwrap().unwrap()
}

#[test]
fn versions_require_exact_platform_stable_flag_semver_and_matching_assets() -> Result<()> {
    let target = release();
    let mut entry = theme();
    entry.as_object_mut().unwrap().remove("url");
    target.recheck(&serde_json::to_vec(&entry)?)?;
    for (field, value) in [
        ("name", json!("other")),
        ("preRelease", json!(true)),
        ("preRelease", Value::Null),
        ("preview", json!(true)),
        ("targetPlatform", json!("web")),
        ("downloadable", json!(false)),
        ("version", json!("latest")),
        ("version", json!("6.7.0-beta.1")),
        ("version", json!("6.7.0+build")),
        ("error", json!("withdrawn")),
        ("url", json!("https://example.org/other")),
    ] {
        let mut entry = theme();
        entry[field] = value;
        assert!(target.recheck(&serde_json::to_vec(&entry)?).is_err(), "{field}");
    }
    for key in ["download", "sha256"] {
        let mut entry = theme();
        let url = entry["files"][key].as_str().unwrap().replace("6.7.0", "6.8.0");
        entry["files"][key] = json!(url);
        assert!(target.recheck(&serde_json::to_vec(&entry)?).is_err());
    }
    let mut native = json!({
        "namespace":"rust-lang","name":"rust-analyzer","targetPlatform":"win32-x64",
        "preRelease":true,"downloadable":true,"version":"0.4.3171",
        "files":{
            "download":"https://open-vsx.org/api/rust-lang/rust-analyzer/win32-x64/0.4.3171/file/rust-lang.rust-analyzer-0.4.3171@win32-x64.vsix",
            "sha256":"https://open-vsx.org/api/rust-lang/rust-analyzer/win32-x64/0.4.3171/file/rust-lang.rust-analyzer-0.4.3171@win32-x64.sha256"
        }
    });
    let id = "rust-lang.rust-analyzer";
    assert!(Release::parse(&native, id, Some("win32-x64"))?.is_none());
    native["preRelease"] = false.into();
    assert!(Release::parse(&native, id, Some("linux-x64"))?.is_none());
    assert!(Release::parse(&native, id, Some("win32-x64"))?.is_some());
    Ok(())
}

#[test]
fn versions_reject_overflow_duplicates_wrong_ids_and_stale_offsets() -> Result<()> {
    let id = release().id;
    let mut response = json!({"offset":0,"totalSize":1,"extensions":[theme()]});
    let parse = |value: &Value| Page::parse(&id, 0, &serde_json::to_vec(value).unwrap(), None);
    assert_eq!(parse(&response)?.releases, [release()]);
    response["offset"] = 100.into();
    assert!(parse(&response).is_err());
    response["offset"] = 0.into();
    response["extensions"][0]["namespace"] = json!("elsewhere");
    assert!(parse(&response).is_err());
    for n in [2, SIZE + 1] {
        response["extensions"] = json!(vec![theme(); n]);
        response["totalSize"] = n.into();
        assert!(parse(&response).is_err());
    }
    assert!(Page::load("bad/../../id", 0).is_err());
    assert!(Page::load(&id, 1).is_err());
    Ok(())
}

#[test]
fn versions_pin_reviewed_digest_and_exact_manifest_before_publication() -> Result<()> {
    use sha2::{Digest, Sha256};
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer.start_file("extension/package.json", zip::write::SimpleFileOptions::default())?;
    writer.write_all(br#"{"name":"github-vscode-theme","publisher":"GitHub","version":"6.6.1","main":"./index.js"}"#)?;
    writer.start_file("extension/index.js", zip::write::SimpleFileOptions::default())?;
    writer.write_all(b"throw new Error('do not run')")?;
    let bytes = writer.finish()?.into_inner();
    let checked = Checked { release: release(), digest: format!("{:x}", Sha256::digest(&bytes)) };
    let mut changed = bytes.clone();
    changed.push(0);
    assert!(checked.checked_bytes(changed).is_err());
    let tmp = tempfile::tempdir()?;
    let expected = Some((checked.release.id.as_str(), "6.7.0"));
    let result = install::install_vsix(&checked.checked_bytes(bytes)?, tmp.path(), expected, None);
    assert!(result.unwrap_err().to_string().contains("does not match"));
    assert!(!tmp.path().join("extensions").join(&checked.release.id).exists());
    Ok(())
}

#[test]
fn live_stable_versions_when_enabled() -> Result<()> {
    if std::env::var_os("VSRUSTIUM_TEST_OPEN_VSX").is_none() {
        return Ok(());
    }
    let page = Page::load("GitHub.github-vscode-theme", 0)?;
    let chosen =
        page.releases.into_iter().find(|r| r == &release()).context("6.7.0 unavailable")?;
    let checked = chosen.check(&std::sync::atomic::AtomicBool::new(false))?;
    let tmp = tempfile::tempdir()?;
    let installed = install::install_vsix(
        &checked.download()?,
        tmp.path(),
        Some((&checked.release.id, "6.7.0")),
        None,
    )?;
    assert_eq!(installed.package.unwrap().manifest.version, "6.7.0");
    Ok(())
}
