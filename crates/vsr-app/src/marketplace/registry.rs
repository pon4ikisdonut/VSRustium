//! Open VSX metadata and bounded downloads. A checksum is not a publisher signature.
use crate::install::{valid_id, MAX_PACKAGE};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    process::{Command, Stdio},
};

const API: &str = "https://open-vsx.org/api/";
const MAX_METADATA: u64 = 2 * 1024 * 1024;
pub(super) mod versions;

enum Query<'a> {
    Search(&'a str),
    Versions(&'a str, usize),
}

fn registry_url(url: &str) -> bool {
    url.starts_with(API)
        && url.len() <= 2048
        && url.bytes().all(|c| c.is_ascii_graphic())
        && !url.contains(['\\', '?', '#'])
        && !url.split('/').any(|p| matches!(p, "." | ".."))
}

fn fetch(url: &str, query: Option<Query<'_>>, limit: u64) -> Result<Vec<u8>> {
    ensure!(registry_url(url), "Invalid registry URL");
    let mut command = Command::new(crate::system_curl::curl_path()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
        .args([
            "-q",
            "--silent",
            "--fail",
            "--globoff",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--location",
            "--max-redirs",
            "3",
            "--connect-timeout",
            "8",
            "--max-time",
            "45",
            "--max-filesize",
        ])
        .arg(limit.to_string());
    match query {
        Some(Query::Search(q)) => {
            command.args(["--get", "--data-urlencode", &format!("query={q}"), "--data", "size=24"]);
        }
        Some(Query::Versions(id, offset)) => {
            ensure!(valid_id(id), "Invalid extension ID");
            command.args([
                "--get",
                "--data-urlencode",
                &format!("extensionId={id}"),
                "--data",
                "includeAllVersions=true",
                "--data",
                &format!("size={}", versions::SIZE),
                "--data",
                &format!("offset={offset}"),
            ]);
        }
        None => {}
    }
    let mut child = command
        .arg("--url")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot start system curl for Open VSX")?;
    let mut bytes = Vec::new();
    let result =
        child.stdout.take().context("Missing curl output")?.take(limit + 1).read_to_end(&mut bytes);
    let status = child.wait()?;
    result?;
    ensure!(
        bytes.len() as u64 <= limit && status.code() != Some(63),
        "Registry response exceeds size limit"
    );
    ensure!(status.code() != Some(28), "Open VSX timed out. Try again.");
    ensure!(status.success(), "Open VSX request failed ({status})");
    Ok(bytes)
}

#[derive(Clone)]
pub(super) struct Item {
    pub id: String,
    pub version: String,
    pub description: String,
    url: String,
    checksum: Option<String>,
}

impl Item {
    pub(super) fn parse(entry: &Value) -> Option<Self> {
        let publisher = entry["namespace"].as_str()?;
        let name = entry["name"].as_str()?;
        let version = entry["version"].as_str()?;
        let url = entry["files"]["download"].as_str()?;
        let id = format!("{publisher}.{name}");
        let stem = url.strip_suffix(".vsix")?;
        if !valid_id(&id)
            || !registry_url(url)
            || version.is_empty()
            || version.len() > 100
            || version.contains(char::is_control)
        {
            return None;
        }
        let checksum = entry["files"]["sha256"]
            .as_str()
            .filter(|s| registry_url(s) && s.strip_suffix(".sha256") == Some(stem))
            .map(str::to_owned);
        Some(Self {
            id,
            version: version.to_owned(),
            description: entry["description"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(220)
                .collect(),
            url: url.to_owned(),
            checksum,
        })
    }

    pub fn has_checksum(&self) -> bool {
        self.checksum.is_some()
    }

    pub fn download(&self) -> Result<Vec<u8>> {
        let url =
            self.checksum.as_ref().context("No matching SHA-256 checksum provided by Open VSX")?;
        let checksum = fetch(url, None, 1024)?;
        let bytes = fetch(&self.url, None, MAX_PACKAGE)?;
        verify_checksum(&bytes, &checksum)?;
        Ok(bytes)
    }
}

fn verify_checksum(bytes: &[u8], checksum: &[u8]) -> Result<()> {
    let digest = parse_digest(checksum)?;
    ensure!(
        digest.eq_ignore_ascii_case(&format!("{:x}", Sha256::digest(bytes))),
        "Open VSX SHA-256 mismatch. Package discarded."
    );
    Ok(())
}

fn parse_digest(checksum: &[u8]) -> Result<&str> {
    let digest = std::str::from_utf8(checksum)?.trim();
    ensure!(
        digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit()),
        "Invalid Open VSX SHA-256 checksum"
    );
    Ok(digest)
}

fn parse_results(data: &[u8]) -> Result<Vec<Item>> {
    let response: Value = serde_json::from_slice(data)?;
    let entries = response["extensions"].as_array().context("Invalid registry response")?;
    Ok(entries.iter().take(24).filter_map(Item::parse).collect())
}

pub(super) fn search(query: &str) -> Result<Vec<Item>> {
    if let Some(id) = query.strip_prefix("@id:") {
        let id = id.trim();
        ensure!(valid_id(id), "Enter an extension ID such as publisher.extension");
        let (publisher, name) = id.split_once('.').context("Missing publisher")?;
        let url = format!("{API}{publisher}/{name}/latest");
        let data =
            fetch(&url, None, MAX_METADATA).context("Cannot check this extension on Open VSX")?;
        let item = Item::parse(&serde_json::from_slice(&data)?)
            .filter(|i| i.id.eq_ignore_ascii_case(id))
            .context("Open VSX did not return the selected extension")?;
        return Ok(vec![item]);
    }
    parse_results(&fetch(
        "https://open-vsx.org/api/-/search",
        Some(Query::Search(query)),
        MAX_METADATA,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install;

    #[test]
    fn restrict_downloads_to_registry() {
        let mut sample = serde_json::json!({"extensions":[{"namespace":"author","name":"theme","version":"1","files":{"download":"https://open-vsx.org/api/test.vsix","sha256":"https://open-vsx.org/api/test.sha256"}}]});
        let items = parse_results(&serde_json::to_vec(&sample).unwrap()).unwrap();
        assert_eq!(items[0].id, "author.theme");
        assert!(items[0].has_checksum());
        for path in [
            "https://open-vsx.org/api/other.sha256",
            "https://open-vsx.org.invalid/api/test.sha256",
            "https://open-vsx.org/api/../test.sha256",
        ] {
            sample["extensions"][0]["files"]["sha256"] = path.into();
            assert!(
                !parse_results(&serde_json::to_vec(&sample).unwrap()).unwrap()[0].has_checksum()
            );
        }
        sample["extensions"][0]["files"]["download"] =
            "https://open-vsx.org.invalid/api/test.vsix".into();
        assert!(parse_results(&serde_json::to_vec(&sample).unwrap()).unwrap().is_empty());
        assert!(search("@id:../../outside").is_err());
    }

    #[test]
    fn checksum_failure_prevents_opening_downloaded_bytes() {
        let hex = b"BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD\r\n";
        assert!(verify_checksum(b"abc", hex).is_ok());
        assert!(verify_checksum(b"abcd", hex).is_err());
        assert!(verify_checksum(b"abc", b"").is_err());
        assert!(verify_checksum(b"abc", &[b'x'; 64]).is_err());
    }

    #[test]
    fn live_theme_install_when_enabled() {
        if std::env::var_os("VSRUSTIUM_TEST_OPEN_VSX").is_none() {
            return;
        }
        let sample = search("github-vscode-theme")
            .unwrap()
            .into_iter()
            .find(|i| i.id == "GitHub.github-vscode-theme")
            .unwrap();
        let folder = tempfile::tempdir().unwrap();
        let bytes = sample.download().unwrap();
        let installed =
            install::install_vsix(&bytes, folder.path(), Some((&sample.id, &sample.version)), None)
                .unwrap()
                .package
                .unwrap();
        assert_eq!(installed.id, sample.id);
        let exact = search("@id:GitHub.github-vscode-theme").unwrap();
        assert_eq!(exact[0].id, installed.id);
        let disabled = install::toggle(folder.path(), installed).unwrap().package.unwrap();
        assert!(!disabled.enabled);
        let enabled = install::toggle(folder.path(), disabled).unwrap().package.unwrap();
        assert!(enabled.enabled);
        install::uninstall(folder.path(), &enabled).unwrap();
        assert!(!enabled.path.exists());
    }
}
