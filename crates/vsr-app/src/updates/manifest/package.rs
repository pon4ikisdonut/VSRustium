use std::path::Path;

use anyhow::{ensure, Context, Result};

use super::{authenticate, check_bytes, Asset, PIN};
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
    let m = authenticate(dir, pin, installed)?;
    // The full canonical target list is signed. Look up an exact name before
    // opening anything except the fixed manifest and its detached signature.
    let asset = m
        .assets
        .into_iter()
        .find(|a| a.name == name)
        .context("This filename is absent from the signed release")?;
    ensure!(matches_build(&asset, target), "Package does not match this build OS and architecture");
    ensure!(path.symlink_metadata()?.is_file(), "Expected an ordinary download");
    check_bytes(dir, &asset)?;
    Ok(VerifiedPackage {
        version: m.version,
        commit: m.commit,
        name: asset.name,
        kind: asset.kind,
        runtime: asset.runtime,
        size: asset.size,
        sha256: asset.sha256,
    })
}
