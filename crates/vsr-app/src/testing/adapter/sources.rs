//! Validate adapter-provided locations as local saved text, including line
//! bounds. Reuse the LCOV reader's Windows path and link checks.
use crate::testing::{coverage, Source};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

pub(super) struct Sources<'a> {
    root: &'a Path,
    files: HashMap<PathBuf, Checked>,
    remaining: u64,
}

struct Checked {
    path: PathBuf,
    lines: usize,
    digest: String,
}

impl<'a> Sources<'a> {
    pub fn new(root: &'a Path) -> Result<Self> {
        ensure!(root.is_dir() && root.canonicalize()? == root, "Workspace folder changed");
        Ok(Self { root, files: HashMap::new(), remaining: 32 * 1024 * 1024 })
    }

    fn file(&mut self, path: &Path) -> Result<&Checked> {
        if !self.files.contains_key(path) {
            ensure!(self.files.len() < 256, "Adapter sources exceed 256 files");
            ensure!(
                path.is_absolute() && !path.to_string_lossy().chars().any(char::is_control),
                "Expected a local absolute test source"
            );
            let canonical = coverage::local_file(self.root, path)
                .with_context(|| format!("Invalid adapter source {}", path.display()))?;
            let file = File::open(&canonical)?;
            let meta = file.metadata()?;
            ensure!(meta.is_file() && canonical.canonicalize()? == canonical, "Source changed");
            let cap = self.remaining.min(4 * 1024 * 1024);
            ensure!(meta.len() <= cap, "Adapter sources exceed 4 MiB per file or 32 MiB total");
            let mut data = Vec::new();
            file.take(cap + 1).read_to_end(&mut data)?;
            ensure!(data.len() as u64 == meta.len(), "Adapter source changed during validation");
            self.remaining -= meta.len();
            let mut lines = 1;
            for (i, &byte) in data.iter().enumerate() {
                if byte == b'\n' || (byte == b'\r' && data.get(i + 1) != Some(&b'\n')) {
                    lines += 1;
                }
            }
            let digest = format!("{:x}", Sha256::digest(&data));
            self.files.insert(path.to_owned(), Checked { path: canonical, lines, digest });
        }
        Ok(&self.files[path])
    }

    pub fn check(&mut self, source: &mut Source) -> Result<&str> {
        let file = self.file(&source.path)?;
        ensure!((1..=file.lines).contains(&source.line), "Invalid test source line");
        source.path.clone_from(&file.path);
        Ok(&file.digest)
    }

    pub fn coverage(
        &mut self,
        records: Vec<super::report::FileCoverage>,
    ) -> Result<coverage::Report> {
        ensure!(records.len() <= 128, "Too many adapter coverage files");
        let mut data = BTreeMap::<PathBuf, BTreeMap<usize, bool>>::new();
        let mut remaining = 65_536usize;
        let root = self.root;
        for record in records {
            let file = self.file(&record.path)?;
            let rows = data.entry(file.path.strip_prefix(root)?.to_owned()).or_default();
            remaining =
                remaining.checked_sub(record.lines.len()).context("Too many covered statements")?;
            for (line, hit) in record.lines {
                ensure!((1..=file.lines).contains(&line), "Invalid statement coverage line");
                *rows.entry(line).or_default() |= hit;
            }
        }
        coverage::assemble("Extension · statement start lines".into(), data)
    }
}
