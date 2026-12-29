use super::*;
use std::{io::Write, path::Path};
use zip::{write::SimpleFileOptions, ZipWriter};

const VERSION: &str = "0.2.3";

fn inert() -> Vec<u8> {
    let mut header = vec![0; 90];
    header[..2].copy_from_slice(b"MZ");
    header[60] = 64;
    header[64..70].copy_from_slice(b"PE\0\0\x64\x86");
    header[88..].copy_from_slice(b"\x0b\x02");
    header
}

fn fixture(method: CompressionMethod, header: &[u8]) -> Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(method);
    for name in FILES {
        zip.start_file(name, options)?;
        if name == EXE {
            zip.write_all(header)?;
            writeln!(zip, "VSRustium {VERSION}")?;
        } else {
            zip.write_all(b"ordinary data")?;
        }
    }
    Ok(zip.finish()?.into_inner())
}

#[test]
fn portable_checks_the_same_bytes_as_the_digest_and_caps_the_snapshot() -> Result<()> {
    let bytes = fixture(CompressionMethod::Stored, &inert())?;
    let mut asset = Asset {
        name: "fixture.zip".into(),
        kind: "portable-zip".into(),
        platform: "windows".into(),
        arch: "x86_64".into(),
        runtime: "windows-10".into(),
        size: bytes.len() as u64,
        sha256: format!("{:x}", Sha256::digest(&bytes)),
    };
    check(bytes.as_slice(), &asset, VERSION)?;
    let mut other = inert();
    other[2] = 1;
    let replaced = fixture(CompressionMethod::Stored, &other)?;
    inspect(&replaced, VERSION)?;
    assert_eq!(bytes.len(), replaced.len());
    assert!(check(replaced.as_slice(), &asset, VERSION).is_err());
    assert!(check(&bytes[1..], &asset, VERSION).is_err());
    assert!(check(bytes.as_slice().chain(&b"x"[..]), &asset, VERSION).is_err());
    asset.size = MAX_ZIP + 1;
    assert!(check(io::empty(), &asset, VERSION).unwrap_err().to_string().contains("64 MiB"));
    Ok(())
}

#[test]
fn portable_checks_pe32_plus_amd64_and_banner_across_the_read_boundary() -> Result<()> {
    let mut header = inert();
    header.resize(MIB - 4, 0);
    let bytes = fixture(CompressionMethod::Deflated, &header)?;
    inspect(&bytes, VERSION)?;
    assert!(inspect(&bytes, "0.2.4").is_err());
    for index in [0, 60, 63, 64, 68, 69, 89] {
        let mut bad = inert();
        bad[index] ^= 0xff;
        let bytes = fixture(CompressionMethod::Stored, &bad)?;
        assert!(inspect(&bytes, VERSION).is_err(), "header index {index}");
    }
    Ok(())
}

#[test]
fn portable_rejects_duplicate_unsafe_and_conflicting_names() -> Result<()> {
    let bytes = fixture(CompressionMethod::Stored, &inert())?;
    let start = directory(&bytes)?;
    for name in [
        "CHANGELOG.md", // duplicate
        "license-seti",
        "../evil1.exe",
        "a\\hidden.txt",
        "LICENSE-set/",
        "LICENSE:seti",
        "LICENSE-set ",
        "LICENSE-set\0",
    ] {
        let mut changed = bytes.clone();
        let mut count = 0;
        for offset in 0..=bytes.len() - name.len() {
            if &bytes[offset..offset + name.len()] == b"LICENSE-seti" {
                changed[offset..offset + name.len()].copy_from_slice(name.as_bytes());
                count += 1;
            }
        }
        assert_eq!(count, 2, "{name:?}");
        assert!(inspect(&changed, VERSION).is_err(), "{name:?}");
    }
    for at in [30, start + 46] {
        let mut changed = bytes.clone();
        changed[at] = b'V';
        assert!(inspect(&changed, VERSION).is_err(), "name at {at}");
    }
    Ok(())
}

#[test]
fn portable_rejects_links_non_regular_files_overlaps_extras_and_bad_crc() -> Result<()> {
    let bytes = fixture(CompressionMethod::Stored, &inert())?;
    let first = directory(&bytes)?;
    let second = first + 46 + EXE.len();
    let reject = |label, mutate: &dyn Fn(&mut [u8])| {
        let mut changed = bytes.clone();
        mutate(&mut changed);
        assert!(inspect(&changed, VERSION).is_err(), "{label}");
    };
    for mode in [0o120777_u16, 0o040755, 0o010600, 0o060600] {
        reject("mode", &|b| b[first + 40..first + 42].copy_from_slice(&mode.to_le_bytes()));
    }
    reject("directory", &|b| b[first + 38] |= 0x10);
    reject("reparse point", &|b| b[first + 39] |= 4);
    reject("shared data", &|b| b[second + 42..second + 46].fill(0));
    reject("local extra", &|b| b[28] = 1);
    reject("central extra", &|b| b[first + 30] = 1);
    reject("count", &|b| b[bytes.len() - 12] += 1);
    reject("encrypted", &|b| {
        b[6] |= 1;
        b[first + 8] |= 1;
    });
    for size in [0, MAX_ASSET as u32] {
        reject("uncompressed size", &|b| {
            b[22..26].copy_from_slice(&size.to_le_bytes());
            b[first + 24..first + 28].copy_from_slice(&size.to_le_bytes());
        });
    }
    reject("executable CRC", &|b| b[30 + EXE.len() + 2] ^= 1);
    reject("last license CRC", &|b| b[first - 1] ^= 1);
    Ok(())
}

// Structure only. The optional published file is not a trusted fixture or key.
#[test]
fn portable_inspects_published_windows_zip_when_requested() -> Result<()> {
    let Some(path) = std::env::var_os("VSRUSTIUM_TEST_WINDOWS_ZIP") else { return Ok(()) };
    let path = Path::new(&path);
    let version = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("vsrustium-"))
        .and_then(|name| name.strip_suffix("-windows-x86_64.zip"))
        .context("Use the exact published ZIP filename")?;
    let parsed = semver::Version::parse(version)?;
    ensure!(parsed.pre.is_empty() && parsed.build.is_empty(), "Expected stable version");
    let file = vsr_workspace::snapshot::open_regular_nofollow(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_ZIP + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_ZIP, "Oversized ZIP");
    inspect(&bytes, version)
}
