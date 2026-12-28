//! Unpacked development projects can contain arbitrary build trees. Compare
//! their manifest and resolved entry module. They still require full trust.
use crate::install::{read_folder, FolderIdentity, MAX_PACKAGE};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fmt, io::Read, path::Path};
use vsr_lsp::ExtensionManifest;

#[derive(PartialEq, Eq)]
pub(crate) enum Source {
    Managed(FolderIdentity),
    Local { manifest: [u8; 32], entry: [u8; 32] },
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Managed(_) => "managed extension files",
            Self::Local { .. } => "local manifest and entry",
        })
    }
}

impl Source {
    pub(crate) fn capture(
        folder: &Path,
        request: &Value,
        package: &ExtensionManifest,
        managed: bool,
    ) -> Result<Self> {
        if managed {
            let (manifest, identity) = read_folder(folder)?;
            ensure!(&manifest == package, "Installed extension changed. Refresh Extensions.");
            return Ok(Self::Managed(identity));
        }
        let digest = |key: &str, limit: u64| -> Result<[u8; 32]> {
            let path = request[key].as_str().context("Missing extension file")?;
            let mut reader = crate::file_access::open_regular(Path::new(path))?.take(limit + 1);
            let mut hash = Sha256::new();
            let size = std::io::copy(&mut reader, &mut hash)?;
            ensure!(size <= limit, "The extension {key} exceeds the review limit ({limit} bytes).");
            Ok(hash.finalize().into())
        };
        Ok(Self::Local {
            manifest: digest("manifest", 1024 * 1024)?,
            entry: digest("entry", MAX_PACKAGE)?,
        })
    }
}
