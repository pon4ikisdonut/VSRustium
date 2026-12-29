//! Offline inspection of the authenticated Windows portable package. No extraction.
use super::{Asset, Digest, Sha256, MAX_ASSET};
use anyhow::{ensure, Context, Result};
use std::collections::BTreeSet;
use std::io::{self, Cursor, Read};
use zip::{CompressionMethod, ZipArchive};

const MIB: usize = 1024 * 1024;
const MAX_ZIP: u64 = 64 * MIB as u64;
const EXE: &str = "vsr-app.exe";
const FILES: [&str; 8] = [
    EXE,
    "README.md",
    "CHANGELOG.md",
    "LICENSE",
    "LICENSE-codicons",
    "LICENSE-seti",
    "LICENSE-vscode",
    "NOTICE.md",
];

pub(super) fn check(file: impl Read, asset: &Asset, version: &str) -> Result<()> {
    ensure!(
        asset.platform == "windows" && asset.arch == "x86_64" && asset.kind == "portable-zip",
        "Expected a Windows x64 portable ZIP"
    );
    ensure!((1..=MAX_ZIP).contains(&asset.size), "Windows ZIP exceeds 64 MiB");
    // Never re-open or rewind a mutable file after verifying its digest.
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(asset.size as usize + 1)?;
    file.take(asset.size + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == asset.size && format!("{:x}", Sha256::digest(&bytes)) == asset.sha256,
        "Checksum mismatch for {}",
        asset.name
    );
    inspect(&bytes, version)
}

// The published format is a flat, single-disk ZIP32 without comments,
// extra fields, descriptors or padding. Check its fixed directory footprint
// before the library indexes names (which could otherwise mask duplicates).
fn directory(bytes: &[u8]) -> Result<usize> {
    let count = (FILES.len() as u16).to_le_bytes();
    let size: usize = FILES.iter().map(|name| 46 + name.len()).sum();
    let start = bytes.len().checked_sub(size + 22).context("Truncated Windows ZIP")?;
    let end = &bytes[start + size..];
    ensure!(
        &end[..8] == b"PK\x05\x06\0\0\0\0"
            && end[8..10] == count
            && end[10..12] == count
            && end[12..16] == (size as u32).to_le_bytes()
            && end[16..20] == (start as u32).to_le_bytes()
            && &bytes[start + size - 20..start + size - 16] != b"PK\x06\x07"
            && end[20..] == [0, 0],
        "Unexpected Windows ZIP directory"
    );
    Ok(start)
}

// Check the local and central records agree on the exact bytes of each
// name and the CRC, sizes and flags. No alternate names in extra fields.
fn headers(local: &[u8], central: &[u8], name: &[u8]) -> Result<()> {
    let dos = u16::from_le_bytes([central[38], central[39]]);
    let unix = u16::from_le_bytes([central[40], central[41]]);
    ensure!(
        matches!(central[5], 0 | 3)
            && dos & !0xa1 == 0
            && matches!(unix & 0o170000, 0 | 0o100000)
            && unix & 0o7000 == 0,
        "Expected ordinary Windows ZIP files"
    );
    ensure!(
        &local[..4] == b"PK\x03\x04"
            && &central[..4] == b"PK\x01\x02"
            && local[4..30] == central[6..32]
            && matches!(&central[8..10], [0, 0] | [0, 8])
            && central[28..30] == (name.len() as u16).to_le_bytes()
            && central[30..36] == [0; 6]
            && &local[30..] == name
            && &central[46..] == name,
        "Conflicting or unsupported Windows ZIP headers"
    );
    Ok(())
}

fn inspect(bytes: &[u8], version: &str) -> Result<()> {
    let start = directory(bytes)?;
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    let mut names = BTreeSet::from(FILES);
    ensure!(archive.len() == names.len(), "Unexpected Windows ZIP entry count");
    let mut remaining = MAX_ASSET;
    let mut offset = 0;
    let mut index = start;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i)?;
        ensure!(
            names.remove(entry.name())
                && entry.name_raw() == entry.name().as_bytes()
                && !entry.is_symlink()
                && entry.size() > 0
                && entry.compressed_size() > 0
                && matches!(
                    entry.compression(),
                    CompressionMethod::Stored | CompressionMethod::Deflated
                ),
            "Unexpected Windows ZIP entry"
        );
        remaining = remaining.checked_sub(entry.size()).context("Windows ZIP exceeds 512 MiB")?;
        let name = entry.name_raw();
        let data = offset + 30 + name.len();
        let next = index + 46 + name.len();
        ensure!(
            data <= start
                && next <= bytes.len() - 22
                && entry.header_start() == offset as u64
                && entry.data_start() == data as u64
                && entry.compressed_size() <= (start - data) as u64,
            "Overlapping or misplaced Windows ZIP entry"
        );
        headers(&bytes[offset..data], &bytes[index..next], name)?;
        index = next;
        offset = data + entry.compressed_size() as usize;
    }
    ensure!(offset == start && index == bytes.len() - 22, "Unexpected Windows ZIP data");
    // Only start decompression after checking the whole catalog and size budget.
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let size = entry.size();
        if entry.name() == EXE {
            executable(&mut entry, size, version)?;
        } else {
            // Read through EOF for zip's CRC check, even on non-program files.
            let count = io::copy(&mut entry.take(size + 1), &mut io::sink())?;
            ensure!(count == size, "Incorrect Windows ZIP entry size");
        }
    }
    Ok(())
}

fn executable(file: &mut impl Read, size: u64, version: &str) -> Result<()> {
    let banner = format!("VSRustium {version}\n");
    let mut buffer = vec![0; MIB + banner.len()];
    let mut left = size as usize;
    let mut tail = 0;
    let mut found = false;
    while left > 0 {
        let chunk = left.min(MIB);
        file.read_exact(&mut buffer[tail..tail + chunk])?;
        let block = &buffer[..tail + chunk];
        if tail == 0 {
            let offset = block.get(60..64).context("Missing Windows executable header")?;
            let offset = u32::from_le_bytes(offset.try_into()?) as usize;
            ensure!(
                block.starts_with(b"MZ")
                    && offset >= 64
                    && block.get(offset..).is_some_and(|pe| {
                        pe.starts_with(b"PE\0\0\x64\x86") && pe.get(24..26) == Some(b"\x0b\x02")
                    }),
                "Expected PE32+ AMD64 executable"
            );
        }
        if !found {
            found = block.windows(banner.len()).any(|s| s == banner.as_bytes());
        }
        left -= chunk;
        let used = block.len();
        tail = banner.len().min(used);
        buffer.copy_within(used - tail..used, 0);
    }
    ensure!(file.read(&mut buffer[..1])? == 0, "Incorrect Windows executable size");
    ensure!(found, "Missing expected VSRustium version banner");
    Ok(())
}

#[cfg(test)]
mod tests;
