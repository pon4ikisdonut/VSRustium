use super::*;
use crate::session::{begin, discard, fingerprint, restore, save, session_path, Preference};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

fn window(dir: &Path) -> Result<VsrAppState> {
    let paths =
        vsr_core::AppPaths::from_root_dirs(dir.join("config"), dir.join("data"), dir.join("cache"));
    let project = dir.join("project");
    fs::create_dir_all(&project)?;
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.workspace_root = Some(project.canonicalize()?);
    Ok(state)
}

fn wait(state: &VsrAppState) -> Result<u64> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let owner = state.session_lock.as_ref().unwrap();
    loop {
        match owner.poll()? {
            Progress::Saved(key) => return Ok(key),
            Progress::Idle => panic!("expected an outstanding checkpoint"),
            Progress::Writing => {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

#[test]
fn handing_off_an_in_flight_checkpoint_preserves_the_newer_live_editor() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut live = window(temp.path())?;
    begin(&mut live);
    let id = live.new_untitled_tab();
    live.active_doc_mut().unwrap().insert_text("earlier");
    start(&live, &egui::Context::default(), fingerprint(&live))?;
    live.active_doc_mut().unwrap().insert_text(" and later");
    live.set_tab_pinned(id, true);
    let before = live.tabs.len();

    // Drop joins the writer before the same window reacquires the lock.
    // The earlier snapshot must not turn into a second untitled editor.
    begin(&mut live);
    assert!(live.hot_exit_enabled);
    assert_eq!(live.tabs.len(), before);
    assert_eq!(live.active_tab, Some(id));
    assert!(live.tab_pinned(id));
    assert_eq!(live.active_doc().unwrap().buffer.text(), "earlier and later");
    let mut separate = window(temp.path())?;
    assert_eq!(restore(&mut separate)?, 1);
    assert_eq!(separate.active_doc().unwrap().buffer.text(), "earlier");
    Ok(())
}

#[test]
fn captured_text_survives_later_edits_and_round_trips_through_the_old_reader() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut live = window(temp.path())?;
    begin(&mut live);
    live.new_untitled_tab();
    let text = "строка \"\\\" \t 😀 e\u{301} \r\n".repeat(8192);
    live.active_doc_mut().unwrap().insert_text(&text);
    let original = live.active_doc().unwrap().buffer.text();
    let key = fingerprint(&live);
    start(&live, &egui::Context::default(), key)?;
    live.active_doc_mut().unwrap().insert_text("newer");
    assert_ne!(fingerprint(&live), key);
    assert_eq!(wait(&live)?, key);
    let mut earlier = window(temp.path())?;
    assert_eq!(restore(&mut earlier)?, 1);
    assert_eq!(earlier.active_doc().unwrap().buffer.text(), original);
    save(&live)?;
    drop(live);
    let mut reopened = window(temp.path())?;
    begin(&mut reopened);
    assert_eq!(reopened.active_doc().unwrap().buffer.text(), original + "newer");
    Ok(())
}

#[test]
fn one_writer_holds_ownership_and_does_not_block_editing_or_polling() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut live = window(temp.path())?;
    begin(&mut live);
    live.new_untitled_tab();
    let ctx = egui::Context::default();
    let (gate, release) = mpsc::channel();
    let (started, ready) = mpsc::channel();
    live.session_lock.as_ref().unwrap().start(&live.runtime, &ctx, 3, move || {
        started.send(())?;
        release.recv_timeout(Duration::from_secs(10))?;
        Ok(())
    })?;
    ready.recv_timeout(Duration::from_secs(10))?;
    live.active_doc_mut().unwrap().insert_text("editable");
    assert!(start(&live, &ctx, 4).is_err());
    assert!(matches!(live.session_lock.as_ref().unwrap().poll()?, Progress::Writing));
    let mut other = window(temp.path())?;
    begin(&mut other);
    assert!(!other.hot_exit_enabled);
    gate.send(())?;
    assert_eq!(wait(&live)?, 3);
    start(&live, &ctx, 5)?;
    // Release local recovery like a workspace switch while the write is outstanding.
    live.session_lock = None;
    begin(&mut other);
    assert!(other.hot_exit_enabled);
    assert_eq!(other.active_doc().unwrap().buffer.text(), "editable");
    Ok(())
}

#[test]
fn explicit_save_and_discard_always_supersede_periodic_checkpoints() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut live = window(temp.path())?;
    begin(&mut live);
    let file = live.workspace_root.as_ref().unwrap().join("sample.txt");
    fs::write(&file, "disk")?;
    live.open_file(&file).unwrap();
    live.active_doc_mut().unwrap().insert_text("first ");
    let ctx = egui::Context::default();
    start(&live, &ctx, fingerprint(&live))?;
    live.active_doc_mut().unwrap().insert_text("last ");
    save(&live)?;
    let mut copy = window(temp.path())?;
    restore(&mut copy)?;
    assert_eq!(copy.active_doc().unwrap().buffer.text(), "first last disk");
    live.new_untitled_tab();
    live.active_doc_mut().unwrap().insert_text("also discarded");
    start(&live, &ctx, fingerprint(&live))?;
    discard(&live)?;
    drop(live);
    let mut reopened = window(temp.path())?;
    begin(&mut reopened);
    assert_eq!(reopened.tabs.len(), 1);
    assert_eq!(reopened.active_doc().unwrap().buffer.text(), "disk");
    assert_eq!(fs::read_to_string(file)?, "disk");
    Ok(())
}

#[test]
fn turning_off_recovery_records_the_last_completed_revision_before_releasing_it() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut live = window(temp.path())?;
    begin(&mut live);
    live.new_untitled_tab();
    let mut pref = Preference::new(&live);
    live.active_doc_mut().unwrap().insert_text("draft");
    let ctx = egui::Context::default();
    start(&live, &ctx, fingerprint(&live))?;
    live.settings.extra.insert("files.hotExit".into(), "off".into());
    assert!(pref.sync(&mut live));
    assert!(session_path(&live).is_file());
    assert!(start(&live, &ctx, 1).is_err());
    live.active_doc_mut().unwrap().insert_text(" after disabling");
    live.settings.extra.remove("files.hotExit");
    assert!(pref.sync(&mut live));
    assert!(live.hot_exit_enabled);
    assert_eq!(live.active_doc().unwrap().buffer.text(), "draft after disabling");
    Ok(())
}

#[test]
fn failed_checkpoint_is_reported_and_foreground_can_retry() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut live = window(temp.path())?;
    begin(&mut live);
    live.new_untitled_tab();
    live.active_doc_mut().unwrap().insert_text("still here");
    let owner = live.session_lock.as_ref().unwrap();
    let ctx = egui::Context::default();
    owner.start(&live.runtime, &ctx, 1, || anyhow::bail!("test write error"))?;
    assert!(wait(&live).unwrap_err().to_string().contains("test write error"));
    assert!(matches!(owner.poll()?, Progress::Idle));
    owner.start(&live.runtime, &ctx, 2, || anyhow::bail!("second write error"))?;
    save(&live)?;
    drop(live);
    let mut reopened = window(temp.path())?;
    begin(&mut reopened);
    assert_eq!(reopened.active_doc().unwrap().buffer.text(), "still here");
    Ok(())
}
