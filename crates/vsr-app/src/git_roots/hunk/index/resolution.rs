//! A single regular path in a two-head merge. No automatic git add:
//! the exact saved result is the only input to hash-object.
use super::{bytes, capture, git, object, private, Prepared, Snapshot, CHANGED, TEXT};
use crate::file_access::{open_regular, verify_file};
use crate::git_roots::hunk::{attributes, validate};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

pub(super) fn incoming(tree: &git::Worktree) -> Result<String> {
    let data = bytes(&tree.common.join("MERGE_HEAD"), 128)
        .context("Complete Merge requires a regular two-head Git merge.")?;
    let oid = std::str::from_utf8(&data)?.strip_suffix('\n').context("Incomplete MERGE_HEAD.")?;
    ensure!(
        git::oid(oid) && oid.len() == tree.head.len() && oid != tree.head,
        "Expected one incoming commit."
    );
    Ok(oid.to_owned())
}

pub(super) async fn listing(root: &Path, dir: &tempfile::TempDir) -> Result<Vec<u8>> {
    git::inspect(root, &["ls-files", "-sv", "-z"], Some(dir), None).await
}

// Keep other paths as opaque bytes, including names with tabs or invalid UTF-8.
fn entries<'a>(data: &'a [u8], name: &'a str, selected: bool) -> impl Iterator<Item = &'a [u8]> {
    data.split(|&b| b == 0).filter(move |row| {
        row.iter().position(|&b| b == b'\t').is_some_and(|tab| &row[tab + 1..] == name.as_bytes())
            == selected
    })
}

fn stages(name: &str, data: &[u8]) -> Result<[String; 3]> {
    let mut rows = entries(data, name, true);
    let mut ids = [String::new(), String::new(), String::new()];
    for (i, id) in ids.iter_mut().enumerate() {
        let row = rows.next().context("Expected one conflict with Base, Current and Incoming.")?;
        *id = object(row, "M 100644 ", &format!(" {}\t{name}", i + 1))?;
    }
    ensure!(rows.next().is_none(), CHANGED);
    Ok(ids)
}

fn safe_result(text: &str) -> bool {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    crate::ui::review::code(text) == text
        && !text.contains(['\u{200b}', '\u{2060}', '\u{feff}'])
        && !text.lines().any(|line| {
            let trimmed = line.trim_start();
            ["<<<", ">>>", "===", "|||"].into_iter().any(|prefix| trimmed.starts_with(prefix))
        })
}

pub(super) fn check_update(name: &str, oid: &str, before: &[u8], after: &[u8]) -> Result<()> {
    stages(name, before)?;
    let expected = format!("H 100644 {oid} 0\t{name}");
    ensure!(
        entries(after, name, true).eq([expected.as_bytes()])
            && entries(before, name, false).eq(entries(after, name, false)),
        "The prepared index changed other entries. Nothing was staged."
    );
    Ok(())
}

pub(crate) struct Resolution {
    snapshot: Snapshot,
    file: fs::File,
    metadata: fs::Metadata,
    pub name: String,
    pub ids: [String; 3],
}

impl Resolution {
    pub fn commits(&self) -> (&str, &str) {
        (&self.snapshot.tree.head, self.snapshot.merge_head.as_deref().unwrap())
    }

    pub fn normalized(&self) -> bool {
        self.snapshot.conversion.is_some()
    }

    pub async fn review(root: &Path, name: String, editor: &[u8]) -> Result<Self> {
        validate(&name)?;
        let path = root.join(&name);
        let file = open_regular(&path)?;
        let metadata = file.metadata()?;
        let rules = attributes(root, &name).await?;
        ensure!(!rules.custom_merge, "Custom Git merge attributes require manual staging.");
        let (snapshot, original, work) = capture(root, &name, rules, true).await?;
        ensure!(
            Sha256::digest(editor)[..] == snapshot.work,
            "The saved file differs from the editor."
        );
        ensure!(
            safe_result(std::str::from_utf8(&work)?),
            "Review the file for remaining markers or hidden control characters."
        );
        let sparse = git::read(
            root,
            &["config", "--bool", "--default", "false", "--get", "core.sparseCheckout"],
        )
        .await?;
        ensure!(sparse == b"false\n", "Sparse checkouts require manual staging.");
        let dir = private(root)?;
        fs::write(dir.path().join("index"), original)?;
        let ids = stages(&name, &listing(root, &dir).await?)?;
        let incoming = snapshot.merge_head.as_deref().unwrap();
        for (commit, oid) in [(snapshot.tree.head.as_str(), &ids[1]), (incoming, &ids[2])] {
            ensure!(
                git::read(root, &["cat-file", "-t", commit]).await? == b"commit\n",
                "Expected two local Git commits."
            );
            let record = git::read(root, &["ls-tree", "-z", commit, "--", &name]).await?;
            ensure!(
                object(&record, "100644 blob ", &format!("\t{name}\0"))? == *oid,
                "Git stages do not match both commits at this path."
            );
        }
        for oid in &ids {
            let size = git::read(root, &["cat-file", "-s", oid]).await?;
            let size = std::str::from_utf8(&size)?.trim().parse::<usize>()?;
            ensure!(size <= TEXT, "Each Git stage must fit in 512 KiB.");
            let bytes = git::read(root, &["cat-file", "blob", oid]).await?;
            ensure!(
                bytes.len() == size
                    && !bytes.contains(&0)
                    && !bytes.contains(&b'\r')
                    && std::str::from_utf8(&bytes).is_ok(),
                "Expected UTF-8 text stages up to 512 KiB with LF line endings."
            );
        }
        snapshot.check_location(false)?;
        snapshot.verify(&name)?;
        verify_file(&path, &metadata, &file)?;
        Ok(Self { snapshot, file, metadata, name, ids })
    }

    pub async fn prepare(&self) -> Result<Prepared> {
        let root = &self.snapshot.tree.root;
        let rules = attributes(root, &self.name).await?;
        let (current, original, work) = capture(root, &self.name, rules, true).await?;
        ensure!(self.snapshot == current, CHANGED);
        verify_file(&root.join(&self.name), &self.metadata, &self.file)?;
        self.snapshot.prepare_blob(&self.name, &self.ids[1], &original, &work).await
    }

    pub fn install(
        &self,
        prepared: Prepared,
        repo: &mut crate::git_roots::Repository,
    ) -> Result<()> {
        let root = &self.snapshot.tree.root;
        ensure!(repo.root.as_ref() == Some(root) && !prepared.unstaged, CHANGED);
        let staged = prepared.staged;
        self.snapshot.install(&self.name, prepared, || {
            verify_file(&root.join(&self.name), &self.metadata, &self.file)
        })?;
        repo.record_hunk(root, &self.name, staged, false);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_merge_blocks_hidden_markers_and_malformed_or_changed_index_rows() {
        assert!(safe_result("\u{feff}雪\n\tvalue\n"));
        for unsafe_text in [
            "keep\n  <<<<<<< ours",
            "\u{feff}===\n",
            "\t|||",
            ">>> other",
            "value\u{202e}",
            "x\n\u{200b}=======",
            "binary\0",
        ] {
            assert!(!safe_result(unsafe_text));
        }
        let oid = "a".repeat(40);
        let other = format!("H 100644 {oid} 0\tother\tfile\0");
        let mut before = other.clone();
        for stage in 1..=3 {
            before.push_str(&format!("M 100644 {oid} {stage}\tfile\0"));
        }
        let after = format!("{other}H 100644 {oid} 0\tfile\0");
        let check = |a: &str, b: &str| check_update("file", &oid, a.as_bytes(), b.as_bytes());
        assert!(check(&before, &after).is_ok());
        for mode in ["120000", "100755", "160000"] {
            assert!(check(&before.replace("100644", mode), &after).is_err());
        }
        assert!(check(&before.replace(" 3\t", " 2\t"), &after).is_err());
        assert!(check(&before, &after.replace(&other, "")).is_err());
        assert!(check(&before, &after.replace("other", "another")).is_err());
    }
}
