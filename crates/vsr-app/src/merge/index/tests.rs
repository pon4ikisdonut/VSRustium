use super::super::{
    compare::{Comparison, Pair},
    session::Pick,
    source::Side,
};
use super::*;
use crate::{
    git_roots::stash::tests::{git, repository, wait},
    state::Overlay,
};
use anyhow::Result;
use std::{fs, time::Instant};

#[test]
fn literal_path_and_all_three_regular_stages_are_required() -> Result<()> {
    for width in [40, 64] {
        let oid = "a".repeat(width);
        let row = |stage, name: &str| format!("100644 {oid} {stage}\t{name}\0");
        let name = "δ dir/[1]\tfile.txt";
        let good = format!("{}{}{}", row(1, name), row(2, name), row(3, name));
        assert_eq!(read::stages(good.as_bytes(), name)?[1], oid);
        assert!(read::stages(good.as_bytes(), "another").is_err());
        for bad in [
            good.replace("100644", "120000"),
            good.replace("100644", "160000"),
            good.replace("100644", "100664"),
            good.replacen(" 1\t", " 2\t", 1),
            good.replace(&oid, "--not-an-object"),
            good.replace(&row(2, name), ""),
            good.trim_end_matches('\0').to_owned(),
        ] {
            assert!(read::stages(bad.as_bytes(), name).is_err());
        }
    }
    Ok(())
}

#[test]
fn reject_ambiguous_or_partially_edited_regeneration() -> Result<()> {
    let a = "prefix\n<<<<<<< HEAD\nα\n=======\nβ\n>>>>>>> other\nsuffix";
    let b = "prefix\n<<<<<<< Current\nα\n||||||| Base\n以前\n=======\nβ\n>>>>>>> Incoming\nsuffix";
    let oid = "f".repeat(40);
    let bases = read::extract(&a.replace('\n', "\r\n"), b, &oid)?;
    assert_eq!(bases.values, ["以前\r\n"]);
    let mut source = Source::new(a.to_owned());
    assert!(source.add_index_rows(&oid, &bases.values));
    assert_eq!(source.original(), a);
    assert_eq!(source.slice(source.hunks[0].lines(Side::Base)), "以前\r\n");
    assert_eq!(source.slice(source.hunks[0].lines(Side::Current)), "α\n");
    assert_eq!(source.slice(source.hunks[0].lines(Side::Incoming)), "β\n");
    assert_eq!(Comparison::new(&source, 0, Pair::Both).rows, 3);
    assert!(!source.add_index_rows(&oid, &bases.values));
    for changed in [
        a.replace('α', "β"),
        a.replace("prefix", ""),
        a.replace("suffix", "suffix!"),
        a.replace("β\n", ""),
        a.replace("β", "other"),
        format!("{a}\n{a}"),
        format!("\u{feff}{a}"),
        b.to_owned(),
        a.replace("=======", "===="),
    ] {
        assert!(read::extract(&changed, b, &oid).is_err(), "{changed:?}");
    }
    let empty = read::extract(a, &b.replace("以前\n", ""), &oid)?;
    assert_eq!(empty.values, [""]);
    let wider = b
        .replace("<<<<<<<", "<<<<<<<<")
        .replace("|||||||", "||||||||")
        .replace("=======", "========")
        .replace(">>>>>>>", ">>>>>>>>");
    assert_eq!(Source::new(wider.clone()).hunks.len(), 1);
    assert!(read::extract(a, &wider, &oid).is_err());
    Ok(())
}

fn wait_for_lookup(session: &mut Session, state: &VsrAppState) {
    let start = Instant::now();
    while session.lookup.loading() {
        session.poll_base(state);
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(session.lookup.error.is_none(), "{:?}", session.lookup.error);
}

#[test]
fn real_index_in_secondary_root_preserves_drafts_and_undo_without_staging() -> Result<()> {
    resolve_real_index(7)
}

#[test]
fn real_index_respects_custom_conflict_marker_size_and_literal_dividers() -> Result<()> {
    resolve_real_index(12)
}

fn resolve_real_index(width: usize) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let first = repository(dir, "left")?;
    let second = repository(dir, "right")?;
    let name = "δ [1] file.txt";
    let path = second.join(name);
    if width != 7 {
        fs::write(second.join(".gitattributes"), format!("*.txt conflict-marker-size={width}\n"))?;
        git(&second, &["add", "--", ".gitattributes"]);
    }
    let base_underline = if width == 7 { "" } else { "=======\n" };
    let prefix = if width == 7 { "title\n" } else { "<<< value\n<<<<<<< note\ntitle\n" };
    let write = |v: &str| -> Result<()> {
        let underline = if v == "original" { base_underline } else { "" };
        fs::write(&path,format!("\u{feff}{prefix}{v} one\n{underline}unchanged 1\nunchanged 2\nunchanged 3\nunchanged 4\nunchanged 5\n{v} two\nsuffix\n"))?;
        git(&second, &["--literal-pathspecs", "add", "--", name]);
        git(&second, &["commit", "-m", v]);
        Ok(())
    };
    write("original")?;
    git(&second, &["checkout", "-b", "incoming"]);
    write("incoming")?;
    git(&second, &["checkout", "main"]);
    write("current")?;
    let result = std::process::Command::new("git")
        .current_dir(&second)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .args([
            "-c",
            "user.name=VSRustium Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "merge.conflictStyle=merge",
            "-c",
            "rerere.enabled=false",
            "merge",
            "--no-edit",
            "incoming",
        ])
        .output()?;
    assert_eq!(result.status.code(), Some(1), "{}", String::from_utf8_lossy(&result.stderr));
    let index = || git(&second, &["ls-files", "--unmerged"]);
    let before = index();
    assert_eq!(before.lines().count(), 3);
    let original = fs::read_to_string(&path)?.replace('\n', "\r\n");
    assert_eq!(
        original.lines().nth(prefix.lines().count()),
        Some(format!("{} HEAD", "<".repeat(width)).as_str())
    );
    fs::write(&path, &original)?;
    let paths =
        vsr_core::AppPaths::from_root_dirs(dir.join("config"), dir.join("data"), dir.join("cache"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.activate_folders(
        vec![(first.clone(), "Left".into()), (second.clone(), "Right".into())],
        None,
    );
    wait(&mut state);
    state.open_file(&path).unwrap();
    state.git.select(&first);
    state.overlay = Overlay::MergeEditor;
    let ctx = Context::default();
    let mut s = Session::new(&state).unwrap();
    assert_eq!(s.source.hunks.len(), 2);
    assert_eq!(s.source.marker_size, width);
    assert!(s.can_fetch_base(&state));
    s.fetch_base(&state, &ctx);
    assert!(!s.can_fetch_base(&state));
    s.navigate(1);
    s.choose(Pick::Incoming);
    s.navigate(0);
    wait_for_lookup(&mut s, &state);
    assert!(s.lookup.label().is_some());
    assert!(s.source.hunks[0].label(&s.source, Side::Base).starts_with("index "));
    assert_eq!(s.drafts[&1].pick, Pick::Incoming);
    assert_eq!(state.git.current.root.as_ref(), Some(&first));
    assert_eq!(s.source.original(), original.strip_prefix('\u{feff}').unwrap());
    s.choose(Pick::Base);
    let first_base = format!("original one\r\n{}", base_underline.replace('\n', "\r\n"));
    assert_eq!(s.drafts[&0].result, first_base);
    assert!(s.apply(&mut state));
    assert_eq!(s.drafts[&0].pick, Pick::Incoming);
    s.choose(Pick::Base);
    assert_eq!(s.drafts[&0].result, "original two\r\n");
    assert!(s.apply(&mut state));
    assert!(s.ready());
    assert!(s.undo(&mut state));
    assert_eq!(s.drafts[&0].pick, Pick::Base);
    assert!(s.undo(&mut state));
    assert_eq!(s.source.original(), original.strip_prefix('\u{feff}').unwrap());
    assert_eq!(s.drafts[&0].result, first_base);
    assert_eq!(s.drafts[&1].result, "original two\r\n");
    assert_eq!(fs::read_to_string(&path)?, original);
    assert_eq!(index(), before);
    assert!(s.apply(&mut state));
    s.choose(Pick::Incoming);
    assert!(s.apply(&mut state));
    assert!(s.finish(&mut state));
    let saved = fs::read_to_string(&path)?;
    let prefix = prefix.replace('\n', "\r\n");
    assert!(saved.starts_with(&format!("\u{feff}{prefix}{first_base}unchanged 1\r\n")));
    assert!(saved.ends_with("incoming two\r\nsuffix\r\n"));
    assert!(!saved.contains(&"<".repeat(width)));
    assert_eq!(index(), before);
    assert_eq!(fs::read_to_string(first.join("note.txt"))?, "base\n");
    Ok(())
}

#[test]
fn stale_lookup_does_not_change_the_document() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().canonicalize()?;
    let path = dir.join("f.txt");
    let original = "<<<<<<< A\nleft\n=======\nright\n>>>>>>> B\n";
    fs::write(&path, original)?;
    let paths = vsr_core::AppPaths::from_root_dirs(dir.join("c"), dir.join("d"), dir.join("u"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.open_file(&path).unwrap();
    state.git.current.root = Some(dir.clone());
    let mut s = Session::new(&state).unwrap();
    let (sender, receiver) = oneshot::channel();
    s.lookup.pending = Some(Pending { root: dir, workspace: state.git.session(), receiver });
    assert!(sender.send(Ok(Snapshot { oid: "f".repeat(40), values: vec!["x\n".into()] })).is_ok());
    state.active_doc_mut().unwrap().insert_text("draft");
    s.poll_base(&state);
    assert!(s.lookup.error.is_some() && s.lookup.label().is_none());
    assert!(!s.can_fetch_base(&state));
    assert!(s.source.hunks[0].base.is_none());
    assert!(state.active_doc().unwrap().buffer.text().contains("draft"));
    assert_eq!(fs::read_to_string(path)?, original);
    Ok(())
}
