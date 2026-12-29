//! Open VSX v2 provides preRelease on each platform-specific record.
//! Neither a numeric version nor the latest alias alone implies a stable build.
use super::{
    fetch, parse_digest, valid_id, verify_checksum, Query, API, MAX_METADATA, MAX_PACKAGE,
};
use anyhow::{ensure, Context, Result};
use semver::Version;
use serde_json::Value;
use std::collections::BTreeSet;

pub(in crate::marketplace) const SIZE: usize = 100;

fn platform() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "win32-x64",
        ("windows", "aarch64") => "win32-arm64",
        ("windows", "x86") => "win32-ia32",
        ("macos", "x86_64") => "darwin-x64",
        ("macos", "aarch64") => "darwin-arm64",
        ("linux", "x86_64") if cfg!(target_env = "musl") => "alpine-x64",
        ("linux", "aarch64") if cfg!(target_env = "musl") => "alpine-arm64",
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        _ => return None,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::marketplace) struct Release {
    pub id: String,
    pub version: Version,
    pub platform: String,
    metadata: String,
    stem: String,
}

impl Release {
    fn parse(entry: &Value, id: &str, native: Option<&str>) -> Result<Option<Self>> {
        let publisher = entry["namespace"].as_str().context("Missing publisher")?;
        let name = entry["name"].as_str().context("Missing extension name")?;
        let actual = format!("{publisher}.{name}");
        ensure!(actual.eq_ignore_ascii_case(id) && valid_id(&actual), "Unexpected extension ID");
        let target = entry["targetPlatform"].as_str().context("Missing platform")?;
        let number = entry["version"].as_str().context("Missing version")?;
        if (target != "universal" && Some(target) != native)
            || number.len() > 100
            || entry["preRelease"] != false
            || entry["preview"] == true
            || entry["downloadable"] != true
        {
            return Ok(None);
        }
        let Ok(version) = Version::parse(number) else { return Ok(None) };
        if !version.pre.is_empty() || !version.build.is_empty() {
            return Ok(None);
        }
        // Build every URL ourselves. Refuse mixed package, version, or
        // platform records, even if both URLs have the correct origin.
        let base = format!("{API}{publisher}/{name}");
        let metadata = format!("{base}/{target}/{version}");
        let stem = if target == "universal" {
            format!("{base}/{version}/file/{actual}-{version}")
        } else {
            format!("{metadata}/file/{actual}-{version}@{target}")
        };
        let files = &entry["files"];
        if files["sha256"].is_null() || files["download"].is_null() {
            return Ok(None);
        }
        ensure!(
            entry["error"].is_null()
                && (entry["url"].is_null() || entry["url"] == metadata)
                && files["download"] == format!("{stem}.vsix")
                && files["sha256"] == format!("{stem}.sha256"),
            "Version metadata does not match the requested package"
        );
        Ok(Some(Self { id: actual, version, platform: target.into(), metadata, stem }))
    }

    fn recheck(&self, bytes: &[u8]) -> Result<()> {
        let entry: Value = serde_json::from_slice(bytes)?;
        ensure!(
            Self::parse(&entry, &self.id, platform())?.as_ref() == Some(self),
            "Selected version changed or is no longer available. Refresh versions."
        );
        Ok(())
    }

    pub fn check(self, cancelled: &std::sync::atomic::AtomicBool) -> Result<Checked> {
        self.recheck(
            &fetch(&self.metadata, None, MAX_METADATA)
                .context("Selected version unavailable. Refresh versions.")?,
        )?;
        ensure!(!cancelled.load(std::sync::atomic::Ordering::Acquire), "Version lookup cancelled");
        let checksum = fetch(&format!("{}.sha256", self.stem), None, 1024)?;
        Ok(Checked { release: self, digest: parse_digest(&checksum)?.to_ascii_lowercase() })
    }
}

pub(in crate::marketplace) struct Checked {
    pub release: Release,
    pub digest: String,
}

impl Checked {
    pub fn download(&self) -> Result<Vec<u8>> {
        self.checked_bytes(fetch(&format!("{}.vsix", self.release.stem), None, MAX_PACKAGE)?)
    }

    fn checked_bytes(&self, bytes: Vec<u8>) -> Result<Vec<u8>> {
        verify_checksum(&bytes, self.digest.as_bytes())?;
        Ok(bytes)
    }
}

pub(in crate::marketplace) struct Page {
    pub offset: usize,
    pub total: usize,
    pub releases: Vec<Release>,
}

impl Page {
    pub fn load(id: &str, offset: usize) -> Result<Self> {
        ensure!(
            valid_id(id) && offset <= i32::MAX as usize && offset.is_multiple_of(SIZE),
            "Invalid version request"
        );
        let data = fetch(
            "https://open-vsx.org/api/v2/-/query",
            Some(Query::Versions(id, offset)),
            MAX_METADATA,
        )?;
        Self::parse(id, offset, &data, platform())
    }

    fn parse(id: &str, offset: usize, data: &[u8], native: Option<&str>) -> Result<Self> {
        let response: Value = serde_json::from_slice(data)?;
        let entries = response["extensions"].as_array().context("Missing version entries")?;
        let total = response["totalSize"].as_u64().context("Missing version count")?;
        ensure!(
            response["error"].is_null()
                && total <= i32::MAX as u64
                && response["offset"].as_u64() == Some(offset as u64)
                && offset <= total as usize
                && entries.len() == (total as usize - offset).min(SIZE),
            "Invalid or changed version page. Refresh versions."
        );
        let mut releases = Vec::new();
        let mut keys = BTreeSet::new();
        for entry in entries {
            if let Some(release) = Release::parse(entry, id, native)? {
                ensure!(
                    keys.insert((release.version.clone(), release.platform.clone())),
                    "Duplicate version for this platform"
                );
                releases.push(release);
            }
        }
        releases.sort_by(|a, b| b.version.cmp(&a.version).then(a.platform.cmp(&b.platform)));
        Ok(Self { offset, total: total as usize, releases })
    }
}

#[cfg(test)]
pub(in crate::marketplace) mod tests;
