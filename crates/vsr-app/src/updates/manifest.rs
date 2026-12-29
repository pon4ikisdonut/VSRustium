//! Offline verification of a complete signed release or one named download.
//! No network, extraction or execution of downloaded files.
mod package;
mod portable;
use anyhow::{ensure, Context, Result};
use ed25519_dalek::{Signature, VerifyingKey};
pub use package::{verify_update_asset, UpdateChannel, UpdateTarget, VerifiedPackage};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
};

const PIN: &str = include_str!("release-key.hex");
const MANIFEST: &str = "update-manifest.json";
const SIGNATURE: &str = "update-manifest.json.sig";
const MAX_ASSET: u64 = 512 * 1024 * 1024;

// Fields are in the canonical serialization order used by scripts/update-manifest.py.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    assets: Vec<Asset>,
    checksums_sha256: String,
    commit: String,
    schema: u32,
    version: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    arch: String,
    kind: String,
    name: String,
    platform: String,
    runtime: String,
    sha256: String,
    size: u64,
}

/// Check the complete release using only the public key compiled into this client.
/// Returns the stable version and source commit. Does not install any files.
pub fn verify_update(directory: &Path) -> Result<(String, String)> {
    verify(directory, PIN, super::VERSION)
}

fn hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn release_key(text: &str) -> Result<VerifyingKey> {
    let text = text.strip_suffix("\r\n").or_else(|| text.strip_suffix('\n')).unwrap_or(text);
    ensure!(
        !text.is_empty(),
        "This build has no enrolled release signing key. Use the official release page."
    );
    ensure!(hex(text, 64), "Invalid release key encoding");
    let mut bytes = [0; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16)?;
    }
    let key = VerifyingKey::from_bytes(&bytes)?;
    ensure!(!key.is_weak(), "Invalid release key");
    Ok(key)
}

fn ordinary(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        } // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.is_file() && meta.nlink() != 1 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn open_file(dir: &Path, name: &str, limit: u64) -> Result<(File, u64)> {
    let path = dir.join(name);
    let meta = fs::symlink_metadata(&path).with_context(|| format!("Missing {name}"))?;
    ensure!(
        meta.is_file() && ordinary(&meta) && (1..=limit).contains(&meta.len()),
        "Invalid file or size for {name}"
    );
    let file = vsr_workspace::snapshot::open_regular_nofollow(&path)?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file() && ordinary(&opened) && opened.len() == meta.len(),
        "File changed while opening {name}"
    );
    Ok((file, meta.len()))
}

fn read_small(dir: &Path, name: &str, limit: u64) -> Result<Vec<u8>> {
    let (file, size) = open_file(dir, name, limit)?;
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(size + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == size, "File changed while reading {name}");
    Ok(bytes)
}

fn parse(bytes: &[u8], installed: &str) -> Result<Manifest> {
    let m: Manifest = serde_json::from_slice(bytes).context("Invalid update manifest")?;
    let mut canonical = serde_json::to_vec(&m)?;
    canonical.push(b'\n');
    ensure!(canonical == bytes, "Noncanonical manifest format");
    let version = Version::parse(&m.version)?;
    ensure!(
        version.pre.is_empty()
            && version.build.is_empty()
            && version.cmp_precedence(&Version::parse(installed)?).is_gt(),
        "Expected a newer stable release"
    );
    ensure!(
        hex(&m.commit, 40) && m.commit.bytes().any(|c| c != b'0') && hex(&m.checksums_sha256, 64),
        "Invalid commit or checksum binding"
    );
    // Do not infer this from which packages a mirror happens to return.
    let macs = version >= Version::new(0, 2, 3);
    ensure!(m.schema == if macs { 2 } else { 1 }, "Unsupported manifest version");
    let mut expected = vec![
        (
            "windows",
            "x86_64",
            "portable-zip",
            "windows-10",
            format!("vsrustium-{version}-windows-x86_64.zip"),
        ),
        ("linux", "x86_64", "standalone", "glibc-2.36", "vsr-app".into()),
        ("linux", "x86_64", "deb", "glibc-2.36", format!("vsrustium_{version}_amd64.deb")),
        (
            "linux",
            "x86_64",
            "arch",
            "glibc-2.36",
            format!("vsrustium-{version}-1-x86_64.pkg.tar.zst"),
        ),
        (
            "linux",
            "x86_64",
            "appimage",
            "glibc-2.36",
            format!("vsrustium-{version}-x86_64.AppImage"),
        ),
    ];
    if macs {
        for arch in ["arm64", "x86_64"] {
            expected.push((
                "macos",
                arch,
                "app-zip",
                "macos-11.0",
                format!("vsrustium-{version}-macos-{arch}.zip"),
            ));
        }
    }
    ensure!(m.assets.len() == expected.len(), "Unexpected release target count");
    for (asset, (platform, arch, kind, runtime, name)) in m.assets.iter().zip(expected) {
        ensure!(
            asset.arch == arch
                && asset.platform == platform
                && asset.kind == kind
                && asset.runtime == runtime
                && asset.name == name,
            "Unexpected release target for {kind}"
        );
        ensure!(
            (1..=MAX_ASSET).contains(&asset.size) && hex(&asset.sha256, 64),
            "Invalid size or digest for {kind}"
        );
    }
    Ok(m)
}

fn authenticate(dir: &Path, pin: &str, installed: &str) -> Result<Manifest> {
    let key = release_key(pin)?;
    let meta = fs::symlink_metadata(dir)?;
    ensure!(meta.is_dir() && ordinary(&meta), "Expected a release directory");
    let bytes = read_small(dir, MANIFEST, 16384)?;
    let signature = Signature::from_slice(&read_small(dir, SIGNATURE, 64)?)?;
    key.verify_strict(&bytes, &signature).context("Release signature verification failed")?;
    parse(&bytes, installed)
}

fn check_bytes(dir: &Path, asset: &Asset, version: &str) -> Result<()> {
    let (file, size) = open_file(dir, &asset.name, asset.size)?;
    ensure!(size == asset.size, "Length mismatch for {}", asset.name);
    if asset.kind == "portable-zip" {
        return portable::check(file, asset, version);
    }
    let mut hash = Sha256::new();
    let count = io::copy(&mut file.take(size + 1), &mut hash)?;
    ensure!(
        count == size && format!("{:x}", hash.finalize()) == asset.sha256,
        "Checksum mismatch for {}",
        asset.name
    );
    Ok(())
}

fn verify(dir: &Path, pin: &str, installed: &str) -> Result<(String, String)> {
    let m = authenticate(dir, pin, installed)?;

    // Only exact, validated filenames can reach the filesystem. Count entries and
    // compare spelling too, even on case-insensitive filesystems.
    let sidecars: Vec<_> = m
        .assets
        .iter()
        .filter(|a| a.platform != "linux")
        .map(|a| format!("{}.sha256", a.name))
        .collect();
    let mut expected = vec![MANIFEST, SIGNATURE, "SHA256SUMS", "PKGBUILD"];
    expected.extend(sidecars.iter().map(String::as_str));
    expected.extend(m.assets.iter().map(|a| a.name.as_str()));
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        let pos = expected
            .iter()
            .position(|n| name.to_str() == Some(*n))
            .context("Unexpected release entry")?;
        expected.swap_remove(pos);
    }
    ensure!(expected.is_empty(), "Missing release files");

    let mut linux = String::new();
    for asset in &m.assets {
        check_bytes(dir, asset, &m.version)?;
        let line = format!("{}  {}\n", asset.sha256, asset.name);
        if asset.platform == "linux" {
            linux.push_str(&line);
        } else {
            ensure!(
                read_small(dir, &format!("{}.sha256", asset.name), 1024)? == line.as_bytes(),
                "Checksum sidecar mismatch for {}",
                asset.name
            );
        }
    }
    let recipe = read_small(dir, "PKGBUILD", 65536)?;
    linux.push_str(&format!("{:x}  PKGBUILD\n", Sha256::digest(&recipe)));
    ensure!(
        read_small(dir, "SHA256SUMS", 4096)? == linux.as_bytes()
            && format!("{:x}", Sha256::digest(linux.as_bytes())) == m.checksums_sha256,
        "Linux checksums or recipe mismatch"
    );
    Ok((m.version, m.commit))
}

#[cfg(test)]
mod tests;
