mod runtime;

use std::path::Path;

use anyhow::{ensure, Context, Result};

use super::{authenticate, check_bytes, Asset, Manifest, PIN};
use crate::updates::{policy::Platform, VERSION};

/// A report on bytes already read. It must not be used to authorize a later
/// operation on a mutable path, such as extraction or installation.
#[derive(Debug)]
pub struct VerifiedPackage {
    pub version: String,
    pub commit: String,
    pub name: String,
    pub kind: String,
    pub runtime: String,
    pub size: u64,
    pub sha256: String,
}

/// Authenticate one file against the adjacent signed update manifest. This checks
/// the build OS and architecture. The runtime and package manager are advisory.
pub fn verify_update_asset(path: &Path) -> Result<VerifiedPackage> {
    verify(path, PIN, VERSION, Platform::current())
}

/// An explicit installation channel and reported runtime, never inferred from
/// the workspace, the contents of a download directory or a package manager.
#[derive(Debug, PartialEq, Eq)]
pub struct UpdateTarget {
    channel: String,
    runtime: String,
    version: (u16, u16),
}

impl UpdateTarget {
    pub fn parse(channel: &str, runtime: &str) -> Result<Self> {
        let version = runtime_version(channel, runtime)?;
        Ok(Self { channel: channel.into(), runtime: runtime.into(), version })
    }

    pub fn declared_runtime(&self) -> &str {
        &self.runtime
    }

    /// Authenticate the complete catalog and verify only the selected download.
    /// Does not inspect the host libraries or establish installation ownership.
    pub fn verify_package(&self, dir: &Path) -> Result<VerifiedPackage> {
        self.verify_with(dir, PIN, VERSION, Platform::current())
    }

    pub(super) fn verify_with(
        &self,
        dir: &Path,
        pin: &str,
        installed: &str,
        build: Platform,
    ) -> Result<VerifiedPackage> {
        let manifest = authenticate(dir, pin, installed)?;
        let asset = self.select(manifest.assets, build)?;
        checked_package(dir, manifest.version, manifest.commit, asset)
    }

    pub(super) fn select(&self, assets: Vec<Asset>, build: Platform) -> Result<Asset> {
        let asset = select_asset(&self.channel, assets, build)?;
        self.check_minimum(&asset.runtime, "Declared")?;
        Ok(asset)
    }

    fn check_minimum(&self, runtime: &str, source: &str) -> Result<()> {
        let minimum = runtime_version(&self.channel, runtime)?;
        ensure!(
            self.version >= minimum,
            "{source} runtime {} is below the signed minimum {runtime}",
            self.runtime
        );
        Ok(())
    }
}

/// Explicit channel for a local host check. This does not detect installation ownership.
#[derive(Debug, PartialEq, Eq)]
pub struct UpdateChannel(String);

impl UpdateChannel {
    pub fn parse(channel: &str) -> Result<Self> {
        runtime_prefix(channel)?;
        Ok(Self(channel.into()))
    }

    /// Return the checked bytes' report and the measured runtime at policy precision.
    pub fn verify_host(&self, dir: &Path) -> Result<(VerifiedPackage, String)> {
        self.verify_with(dir, PIN, VERSION, Platform::current(), runtime::detect)
    }

    pub(super) fn verify_with(
        &self,
        dir: &Path,
        pin: &str,
        installed: &str,
        build: Platform,
        detect: impl FnOnce() -> Result<String>,
    ) -> Result<(VerifiedPackage, String)> {
        let manifest = authenticate(dir, pin, installed)?;
        let asset = select_asset(&self.0, manifest.assets, build)?;
        let report = checked_package(dir, manifest.version, manifest.commit, asset)?;
        let runtime = detect().context(
            "Cannot measure this host. For a manual comparison use --verify-update-package DIRECTORY CHANNEL RUNTIME",
        )?;
        UpdateTarget::parse(&self.0, &runtime)?.check_minimum(&report.runtime, "Detected")?;
        Ok((report, runtime))
    }
}

fn select_asset(channel: &str, assets: Vec<Asset>, build: Platform) -> Result<Asset> {
    let mut candidates =
        assets.into_iter().filter(|a| a.kind == channel && matches_build(a, build));
    let asset = candidates
        .next()
        .context("No package for this installation channel and build OS and architecture")?;
    ensure!(candidates.next().is_none(), "Ambiguous package for this build and channel");
    Ok(asset)
}

fn runtime_prefix(channel: &str) -> Result<&'static str> {
    match channel {
        "portable-zip" => Ok("windows-"),
        "app-zip" => Ok("macos-"),
        "standalone" | "deb" | "arch" | "appimage" => Ok("glibc-"),
        _ => anyhow::bail!("Unknown installation channel. See --help for supported channels"),
    }
}

fn number(text: &str) -> Result<u16> {
    ensure!(
        (1..=5).contains(&text.len())
            && (text == "0" || !text.starts_with('0'))
            && text.bytes().all(|b| b.is_ascii_digit()),
        "Expected a decimal runtime version component without leading zeros"
    );
    text.parse().context("Runtime version component is too large")
}

// Accept exactly the version fields used by each runtime policy. In
// particular, a Linux kernel or distribution version cannot stand in for libc.
fn runtime_version(channel: &str, runtime: &str) -> Result<(u16, u16)> {
    let prefix = runtime_prefix(channel)?;
    if channel == "portable-zip" {
        let major = runtime.strip_prefix(prefix).context("Expected windows-MAJOR")?;
        return Ok((number(major)?, 0));
    }
    let version =
        runtime.strip_prefix(prefix).with_context(|| format!("Expected {prefix}MAJOR.MINOR"))?;
    let (major, minor) = version.split_once('.').context("Expected a MAJOR.MINOR version")?;
    Ok((number(major)?, number(minor)?))
}

fn matches_build(asset: &Asset, target: Platform) -> bool {
    let (platform, arch) = match target {
        Platform::Windows => ("windows", "x86_64"),
        Platform::Linux => ("linux", "x86_64"),
        Platform::MacIntel => ("macos", "x86_64"),
        Platform::MacArm => ("macos", "arm64"),
        Platform::Source => return false,
    };
    asset.platform == platform && asset.arch == arch
}

pub(super) fn verify(
    path: &Path,
    pin: &str,
    installed: &str,
    target: Platform,
) -> Result<VerifiedPackage> {
    let name = path.file_name().and_then(|v| v.to_str()).context("Expected a package file")?;
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let Manifest { assets, version, commit, .. } = authenticate(dir, pin, installed)?;
    // The full canonical target list is signed. Look up an exact name before
    // opening anything except the fixed manifest and its detached signature.
    let asset = assets
        .into_iter()
        .find(|a| a.name == name)
        .context("This filename is absent from the signed release")?;
    ensure!(matches_build(&asset, target), "Package does not match this build OS and architecture");
    ensure!(path.symlink_metadata()?.is_file(), "Expected an ordinary download");
    checked_package(dir, version, commit, asset)
}

fn checked_package(
    dir: &Path,
    version: String,
    commit: String,
    asset: Asset,
) -> Result<VerifiedPackage> {
    check_bytes(dir, &asset, &version)?;
    Ok(VerifiedPackage {
        version,
        commit,
        name: asset.name,
        kind: asset.kind,
        runtime: asset.runtime,
        size: asset.size,
        sha256: asset.sha256,
    })
}
