use super::super::tests::cached_branch;
use super::*;
use crate::git_roots::stash::tests::{git, repository};
use std::fs;

fn snapshot(root: &Path) -> Result<std::collections::BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = std::collections::BTreeMap::new();
    let mut directories = vec![root.to_owned()];
    while let Some(dir) = directories.pop() {
        for item in fs::read_dir(dir)? {
            let item = item?;
            if item.file_type()?.is_dir() {
                directories.push(item.path());
            } else {
                files.insert(item.path(), fs::read(item.path())?);
            }
        }
    }
    Ok(files)
}

#[tokio::test]
async fn attribute_input_larger_than_a_pipe_checks_the_last_batch() -> Result<()> {
    use std::fmt::Write as _;
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "web")?;
    fs::write(root.join(".gitattributes"), "*.guard filter=vsrguard\n")?;
    let mut files = String::new();
    let stem = "x".repeat(106);
    for i in 0..30_000 {
        write!(files, "src/тест {i:05}-{stem}.ts\0")?;
    }
    let max = crate::git_roots::stash::git::LIMIT;
    let response_len = files.len() + 30_000 * "filter\0unspecified\0".len();
    assert!(files.len() < max && response_len > max);
    inspect::check_paths(&root, None, &files).await?;
    files.push_str("last.guard\0");
    let error = inspect::check_paths(&root, None, &files).await.unwrap_err();
    assert!(error.to_string().contains("file filters"), "{error:#}");
    assert!(inspect::check_paths(&root, None, "file\0incomplete").await.is_err());
    Ok(())
}

#[tokio::test]
async fn ignored_local_file_blocks_switch_without_losing_contents_or_creating_a_branch(
) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "web")?;
    let file = root.join("local.fixture");
    fs::write(&file, "target\n")?;
    git(&root, &["add", "--", "local.fixture"]);
    git(&root, &["commit", "-m", "target"]);
    let oid = cached_branch(&root);
    git(&root, &["rm", "--", "local.fixture"]);
    fs::write(root.join(".gitignore"), "local.fixture\n")?;
    git(&root, &["commit", "-am", "local"]);
    let before = git(&root, &["rev-parse", "HEAD"]);
    fs::write(&file, "local only\n")?;
    let target = Candidate { root: root.clone(), qualified: "team/feature/бета".into(), oid };
    let review = inspect::inspect(&target).await?;
    let error = inspect::checkout(&review, || true).await.unwrap_err();
    assert!(error.to_string().contains("local.fixture"), "{error:#}");
    assert_eq!(fs::read_to_string(file)?, "local only\n");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
    assert!(git(&root, &["branch", "--list", "feature/бета"]).is_empty());
    Ok(())
}

#[tokio::test]
async fn private_attribute_probe_rejects_target_only_filters_without_touching_index_refs_or_files(
) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "offline work")?;
    fs::write(root.join(".gitattributes"), "note.txt filter=vsrguard\n")?;
    git(&root, &["add", "--", ".gitattributes"]);
    git(&root, &["commit", "-m", "target"]);
    let oid = cached_branch(&root);
    git(&root, &["rm", "--", ".gitattributes"]);
    git(&root, &["commit", "-m", "local"]);
    git(&root, &["config", "--local", "filter.vsrguard.smudge", "unused-vsr-fixture-filter"]);
    let mut target =
        Candidate { root: root.clone(), qualified: "team/feature/бета".into(), oid };
    let before = snapshot(&root)?;
    let error = inspect::inspect(&target).await.unwrap_err();
    assert!(error.to_string().contains("file filters"), "{error:#}");
    assert!(before == snapshot(&root)?);

    // The configured driver is harmless when neither side selects it.
    target.oid = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["update-ref", "refs/remotes/team/feature/бета", &target.oid]);
    let before = snapshot(&root)?;
    inspect::inspect(&target).await?;
    assert!(before == snapshot(&root)?);

    // An existing split index may predate the current config settings.
    git(&root, &["update-index", "--split-index"]);
    let before = snapshot(&root)?;
    let error = inspect::inspect(&target).await.unwrap_err();
    assert!(error.to_string().contains("Split indexes"), "{error:#}");
    assert!(before == snapshot(&root)?);
    Ok(())
}

#[tokio::test]
async fn stale_head_destination_remote_and_mapping_never_redirect_the_reviewed_checkout(
) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "web")?;
    let oid = cached_branch(&root);
    let qualified = "team/feature/бета";
    let target = Candidate { root: root.clone(), qualified: qualified.into(), oid: oid.clone() };
    let review = inspect::inspect(&target).await?;
    assert!(inspect::checkout(&review, || false).await.is_err());
    git(&root, &["symbolic-ref", "refs/heads/feature/бета", "refs/heads/other"]);
    assert!(inspect::checkout(&review, || true)
        .await
        .unwrap_err()
        .to_string()
        .contains("symbolic reference"));
    assert!(git(&root, &["branch", "--list", "other"]).is_empty());
    git(&root, &["symbolic-ref", "--delete", "refs/heads/feature/бета"]);
    git(&root, &["checkout", "-b", "same-oid"]);
    assert!(inspect::checkout(&review, || true).await.is_err());
    git(&root, &["commit", "--allow-empty", "-m", "next"]);
    git(&root, &["update-ref", "refs/remotes/team/feature/бета", "HEAD"]);
    assert!(inspect::inspect(&target).await.is_err());
    git(&root, &["update-ref", "refs/remotes/team/feature/бета", &oid]);
    let current = inspect::inspect(&target).await?;
    git(&root, &["update-ref", "refs/remotes/team/feature/бета", "HEAD"]);
    assert!(inspect::checkout(&current, || true).await.is_err());
    git(&root, &["update-ref", "refs/remotes/team/feature/бета", &oid]);
    git(&root, &["tag", qualified]);
    assert!(inspect::inspect(&target).await.is_err());
    git(&root, &["tag", "-d", qualified]);
    git(&root, &["symbolic-ref", "refs/remotes/team/alias", "refs/remotes/team/feature/бета"]);
    let alias = Candidate { root: root.clone(), qualified: "team/alias".into(), oid };
    assert!(inspect::inspect(&alias).await.is_err());
    fs::write(root.join("note.txt"), "unsaved work\n")?;
    assert!(inspect::inspect(&target).await.is_err());
    fs::write(root.join("note.txt"), "base\n")?;
    git(&root, &["config", "--local", "remote.team.fetch", "+refs/tags/*:refs/remotes/team/*"]);
    assert!(inspect::inspect(&target).await.is_err());
    git(&root, &["config", "--local", "remote.team.fetch", "+refs/heads/*:refs/remotes/team/*"]);
    assert!(git(&root, &["branch", "--list", "feature/бета"]).is_empty());
    git(&root, &["branch", "feature/бета"]);
    assert!(inspect::inspect(&target).await.is_err());
    assert_eq!(git(&root, &["branch", "--show-current"]), "same-oid");
    Ok(())
}
