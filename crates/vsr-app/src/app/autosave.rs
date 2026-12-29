//! Schedule saves from frame events. The default off mode has no per-tab work.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use vsr_config::AutoSave;
use vsr_editor::EncodingInfo;

use crate::state::{Overlay, TabContent, VsrAppState};

#[derive(Default)]
pub(super) struct Tracker {
    // Applying a conflict changes the buffer. Only Save and Finish may
    // write this document while the merge editor is reviewing it.
    pub(super) protected_tab: Option<u64>,
    focused_tab: Option<u64>,
    window_focused: bool,
    pending: HashMap<u64, Pending>,
}

struct Pending {
    revision: (u64, EncodingInfo),
    changed: Instant,
    attempted: bool,
    present: bool,
}

impl Tracker {
    /// Returns the next wake-up interval. A failed delayed save is only retried
    /// after a new edit to avoid a loop of error notifications.
    pub(super) fn update(
        &mut self,
        state: &mut VsrAppState,
        window_focused: bool,
        editor_focused: bool,
        now: Instant,
    ) -> Option<Duration> {
        let (workspace, user) = state.auto_save_options();
        let blurred = self.window_focused && !window_focused;
        self.window_focused = window_focused;
        // The palette takes keyboard focus before the user can choose
        // Compare Active File with Saved. Keep the editor's focus identity
        // until that choice is made. Other tabs keep their usual timers.
        let reviewing = match state.overlay {
            Overlay::CommandPalette | Overlay::StashDiff => state.active_tab,
            Overlay::CompareSaved { tab_id } => Some(tab_id),
            _ => None,
        };
        // The folder and file pickers are two steps of the same command.
        // Keep focus until a file is chosen, without suspending timers.
        let browsing = state.overlay.root_picker().is_some();
        let active = state.active_tab.filter(|id| {
            editor_focused
                || (Some(*id) == self.focused_tab && (browsing || Some(*id) == reviewing))
        });
        let previous = std::mem::replace(&mut self.focused_tab, active);
        if workspace.mode != AutoSave::AfterDelay && user.mode != AutoSave::AfterDelay {
            self.pending.clear();
        }
        let triggered = |mode| match mode {
            AutoSave::Off => false,
            AutoSave::OnWindowChange => blurred,
            AutoSave::OnFocusChange => blurred || previous != active,
            AutoSave::AfterDelay => true,
        };
        if state.should_quit
            || (!triggered(workspace.mode) && !triggered(user.mode))
            || matches!(
                state.overlay,
                Overlay::ConfirmQuit | Overlay::ConfirmWorkspace | Overlay::ConfirmCloseTab { .. }
            )
        {
            return None;
        }
        let mut due = Vec::new();
        let mut wait = None;
        for tab in &state.tabs {
            let TabContent::Editor(doc) = &tab.content else { continue };
            let Some(path) = doc.path.as_ref() else { continue };
            if Some(tab.id) == self.protected_tab
                || Some(tab.id) == reviewing
                || !doc.is_dirty()
                || !state.file_snapshots.contains_key(path)
                || state.conflict_states.contains_key(path)
            {
                continue;
            }
            // A workspace change can leave other projects' dirty editors open.
            let policy =
                if workspace == user || state.workspace_owns_file(path) { workspace } else { user };
            if !triggered(policy.mode)
                || (policy.mode == AutoSave::OnFocusChange && !blurred && previous != Some(tab.id))
            {
                continue;
            }
            if policy.mode == AutoSave::AfterDelay {
                let revision = (doc.version, doc.encoding);
                let fresh = || Pending { revision, changed: now, attempted: false, present: true };
                let entry = self.pending.entry(tab.id).or_insert_with(fresh);
                if entry.revision != revision {
                    *entry = fresh();
                }
                entry.present = true;
                if entry.attempted {
                    continue;
                }
                let remaining =
                    policy.delay.saturating_sub(now.saturating_duration_since(entry.changed));
                if !remaining.is_zero() {
                    wait = Some(wait.map_or(remaining, |old: Duration| old.min(remaining)));
                    continue;
                }
                entry.attempted = true;
            }
            due.push(tab.id);
        }
        self.pending.retain(|_, entry| std::mem::take(&mut entry.present));
        for id in due {
            if state.save_tab_inner(id, false) {
                self.pending.remove(&id);
                state.request_repaint();
            }
        }
        wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn test_state(base: &Path, user: &str) -> anyhow::Result<VsrAppState> {
        let paths = vsr_core::AppPaths::from_root_dirs(
            base.join("config"),
            base.join("data"),
            base.join("cache"),
        );
        paths.ensure_dirs()?;
        fs::write(paths.settings_path(), user)?;
        VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)
    }

    #[test]
    fn switching_folders_expires_the_old_timer_without_writing_the_draft() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let a = base.join("project-old");
        let b = base.join("project");
        for root in [&a, &b] {
            fs::create_dir_all(root.join(".vscode"))?;
            fs::write(root.join("note.txt"), "text  ")?;
            fs::write(
                root.join(".vscode/settings.json"),
                r#"{"files.autoSave":"afterDelay","files.autoSaveDelay":50,
                    "files.trimTrailingWhitespace":true,"files.insertFinalNewline":true}"#,
            )?;
        }
        let mut state = test_state(&base, "{}")?;
        let mut tracker = Tracker::default();
        let start = Instant::now();
        let delay = Duration::from_millis(50);
        state.open_folder(&a);
        let old = state.open_file(&a.join("note.txt")).unwrap();
        state.active_doc_mut().unwrap().insert_text("old ");
        assert_eq!(tracker.update(&mut state, true, true, start), Some(delay));

        state.open_folder(&b);
        state.open_file(&b.join("note.txt")).unwrap();
        state.active_doc_mut().unwrap().insert_text("new ");
        assert_eq!(tracker.update(&mut state, true, true, start + delay), Some(delay));
        assert!(!tracker.pending.contains_key(&old));
        assert_eq!(tracker.update(&mut state, true, true, start + delay * 2), None);
        assert_eq!(fs::read_to_string(b.join("note.txt"))?, "new text\n");
        assert_eq!(fs::read_to_string(a.join("note.txt"))?, "text  ");
        assert!(state.tabs.iter().any(|tab| tab.id == old && tab.is_dirty()));
        assert!(state.save_tab(old));
        assert_eq!(fs::read_to_string(a.join("note.txt"))?, "old text  ");
        Ok(())
    }

    #[test]
    fn removed_folder_uses_profile_delay_and_whitespace_rules() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let workspace = base.join("both.code-workspace");
        fs::write(
            &workspace,
            r#"{"folders":[{"path":"one"},{"path":"two"}],"settings":{
                "files.autoSave":"off","files.autoSaveDelay":1,
                "editor.formatOnSave":true,"files.insertFinalNewline":false}}"#,
        )?;
        for folder in ["one", "two"] {
            fs::create_dir(base.join(folder))?;
            fs::write(base.join(folder).join("note.txt"), "body  ")?;
        }
        let mut state = test_state(
            &base,
            r#"{"files.autoSave":"afterDelay","files.autoSaveDelay":700,
                "files.insertFinalNewline":true}"#,
        )?;
        let mut tracker = Tracker::default();
        let start = Instant::now();
        let tick = |tracker: &mut Tracker, state: &mut VsrAppState, ms| {
            tracker.update(state, true, true, start + Duration::from_millis(ms))
        };
        state.open_workspace(&workspace);
        for folder in ["one", "two"] {
            state.open_file(&base.join(folder).join("note.txt")).unwrap();
            state.active_doc_mut().unwrap().insert_text("draft ");
        }
        assert_eq!(tick(&mut tracker, &mut state, 0), None);
        state.remove_folder(&base.join("two"));
        assert_eq!(tick(&mut tracker, &mut state, 1), Some(Duration::from_millis(700)));
        assert_eq!(tick(&mut tracker, &mut state, 700), Some(Duration::from_millis(1)));
        assert_eq!(fs::read_to_string(base.join("two/note.txt"))?, "body  ");
        assert_eq!(tick(&mut tracker, &mut state, 701), None);
        assert_eq!(fs::read_to_string(base.join("two/note.txt"))?, "draft body  \n");
        assert_eq!(fs::read_to_string(base.join("one/note.txt"))?, "body  ");
        Ok(())
    }

    #[test]
    fn workspace_timer_does_not_trigger_external_focus_or_window_saves() -> anyhow::Result<()> {
        for mode in ["onFocusChange", "onWindowChange"] {
            let dir = tempfile::tempdir()?;
            let base = dir.path().canonicalize()?;
            let root = base.join("app");
            let outside = base.join("other.txt");
            fs::create_dir_all(root.join(".vscode"))?;
            fs::write(root.join(".vscode/settings.json"), r#"{"files.autoSave":"afterDelay"}"#)?;
            fs::write(&outside, "text")?;
            let mut state = test_state(&base, &format!(r#"{{"files.autoSave":"{mode}"}}"#))?;
            state.open_folder(&root);
            state.open_file(&outside).unwrap();
            state.active_doc_mut().unwrap().insert_text("draft ");
            let mut tracker = Tracker::default();
            let now = Instant::now();
            tracker.update(&mut state, true, true, now);
            tracker.update(&mut state, true, true, now + Duration::from_secs(2));
            assert_eq!(fs::read_to_string(&outside)?, "text");
            tracker.update(&mut state, true, false, now + Duration::from_secs(3));
            assert_eq!(state.active_doc().unwrap().is_dirty(), mode == "onWindowChange");
            tracker.update(&mut state, false, false, now + Duration::from_secs(4));
            assert_eq!(fs::read_to_string(&outside)?, "draft text");
        }
        Ok(())
    }

    #[test]
    fn delay_restarts_on_edit_and_never_overwrites_an_external_change() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("notes.txt");
        fs::write(&path, "original")?;
        let mut state = test_state(dir.path(), "{}")?;
        state.open_file(&path).expect("opened file");
        let mut tracker = Tracker::default();
        let start = Instant::now();
        let tick = |t: &mut Tracker, s: &mut VsrAppState, ms| {
            t.update(s, true, true, start + Duration::from_millis(ms))
        };
        state.active_doc_mut().unwrap().insert_text("first ");
        assert_eq!(tick(&mut tracker, &mut state, 0), None);
        state.settings.files_auto_save = AutoSave::AfterDelay;
        state.settings.extra.insert("files.autoSaveDelay".into(), 500.into());
        assert_eq!(tick(&mut tracker, &mut state, 1), Some(Duration::from_millis(500)));
        state.active_doc_mut().unwrap().insert_text("again ");
        tick(&mut tracker, &mut state, 400);
        tick(&mut tracker, &mut state, 600);
        assert_eq!(fs::read_to_string(&path)?, "original");
        tick(&mut tracker, &mut state, 900);
        assert_eq!(fs::read_to_string(&path)?, "first again original");
        assert!(!state.active_doc().unwrap().is_dirty());
        state.active_doc_mut().unwrap().insert_text("extra ");
        tick(&mut tracker, &mut state, 950);
        fs::write(&path, "other program")?;
        assert_eq!(tick(&mut tracker, &mut state, 1500), None);
        assert_eq!(fs::read_to_string(&path)?, "other program");
        assert!(state.active_doc().unwrap().is_dirty());
        // Open tabs use canonical paths (private temp roots on macOS and verbatim paths on Windows).
        let opened = state.active_doc().unwrap().path.as_deref().unwrap();
        assert_eq!(opened, path.canonicalize()?);
        assert!(matches!(
            state.conflict_state(opened),
            Some(crate::state::ConflictState::Modified(_))
        ));
        Ok(())
    }

    #[test]
    fn a_discarded_editor_is_not_written_while_confirming_workspace_or_quitting(
    ) -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("draft.txt");
        fs::write(&file, "original")?;
        let mut state = test_state(dir.path(), "{}")?;
        state.settings.files_auto_save = AutoSave::AfterDelay;
        state.settings.extra.insert("files.autoSaveDelay".into(), 50.into());
        state.open_file(&file).unwrap();
        state.active_doc_mut().unwrap().insert_text("draft ");
        let mut tracker = Tracker::default();
        let now = Instant::now();
        tracker.update(&mut state, true, true, now);
        for overlay in [Overlay::ConfirmQuit, Overlay::ConfirmWorkspace] {
            state.overlay = overlay;
            tracker.update(&mut state, false, false, now + Duration::from_secs(1));
            assert_eq!(fs::read_to_string(&file)?, "original");
        }
        state.overlay = Overlay::None;
        state.should_quit = true;
        tracker.update(&mut state, false, false, now + Duration::from_secs(2));
        assert_eq!(fs::read_to_string(&file)?, "original");
        assert!(state.active_doc().unwrap().is_dirty());
        Ok(())
    }

    #[test]
    fn compare_saved_protects_the_dirty_file_from_palette_to_close() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("compare.txt");
        fs::write(&path, "disk")?;
        let mut state = test_state(dir.path(), "{}")?;
        let tab_id = state.open_file(&path).unwrap();
        state.active_doc_mut().unwrap().insert_text("draft ");
        state.settings.extra.insert("files.autoSaveDelay".into(), 50.into());
        let now = Instant::now();
        let later = now + Duration::from_secs(2);
        for mode in [AutoSave::OnFocusChange, AutoSave::OnWindowChange, AutoSave::AfterDelay] {
            let mut tracker = Tracker::default();
            state.settings.files_auto_save = mode;
            tracker.update(&mut state, true, true, now);
            state.overlay = Overlay::CommandPalette;
            tracker.update(&mut state, true, false, later);
            state.overlay = Overlay::CompareSaved { tab_id };
            tracker.update(&mut state, false, false, later);
            state.overlay = Overlay::None;
            let wait = tracker.update(&mut state, true, true, later);
            if mode == AutoSave::AfterDelay {
                assert_eq!(wait, Some(Duration::from_millis(50)));
            }
            assert!(state.active_doc().unwrap().is_dirty());
            assert_eq!(fs::read_to_string(&path)?, "disk");
        }
        Ok(())
    }

    #[test]
    fn merge_review_protects_its_own_tab_until_close_and_resets_pending_saves() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("conflict.txt");
        let other = dir.path().join("unrelated.txt");
        fs::write(&path, "original")?;
        fs::write(&other, "independent")?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            dir.path().join("config"),
            dir.path().join("data"),
            dir.path().join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let protected = state.open_file(&path).unwrap();
        state.active_doc_mut().unwrap().insert_text("applied ");
        let mut tracker = Tracker::default();
        state.settings.files_auto_save = AutoSave::AfterDelay;
        state.settings.extra.insert("files.autoSaveDelay".into(), 50.into());
        let now = Instant::now();
        tracker.update(&mut state, true, true, now);
        state.open_file(&other).unwrap();
        state.active_doc_mut().unwrap().insert_text("second ");
        tracker.protected_tab = Some(protected);
        state.overlay = Overlay::MergeEditor;
        tracker.update(&mut state, true, true, now);
        let later = now + Duration::from_secs(1);
        assert_eq!(tracker.update(&mut state, true, false, later), None);
        assert_eq!(fs::read_to_string(&other)?, "second independent");
        assert_eq!(fs::read_to_string(&path)?, "original");
        for mode in [AutoSave::OnFocusChange, AutoSave::OnWindowChange] {
            state.settings.files_auto_save = mode;
            tracker.update(&mut state, true, true, later);
            tracker.update(&mut state, false, false, later);
            assert_eq!(fs::read_to_string(&path)?, "original");
        }
        tracker.protected_tab = None;
        state.overlay = Overlay::None;
        state.settings.files_auto_save = AutoSave::AfterDelay;
        assert_eq!(tracker.update(&mut state, true, true, later), Some(Duration::from_millis(50)));
        assert_eq!(fs::read_to_string(&path)?, "original");
        tracker.update(&mut state, true, true, later + Duration::from_millis(50));
        assert_eq!(fs::read_to_string(&path)?, "applied original");
        Ok(())
    }

    #[test]
    fn focus_and_window_changes_are_distinct_and_skip_untitled_buffers() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("focus.txt");
        fs::write(&path, "")?;
        let mut state = test_state(dir.path(), "{}")?;
        state.open_file(&path).expect("opened file");
        let mut tracker = Tracker::default();
        let now = Instant::now();
        state.settings.files_auto_save = AutoSave::OnFocusChange;
        state.active_doc_mut().unwrap().insert_text("hello");
        tracker.update(&mut state, true, true, now);
        tracker.update(&mut state, true, false, now);
        assert_eq!(fs::read_to_string(&path)?, "hello");
        state.settings.files_auto_save = AutoSave::OnWindowChange;
        state.active_doc_mut().unwrap().insert_text(" world");
        tracker.update(&mut state, true, true, now);
        state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("untitled");
        tracker.update(&mut state, true, true, now);
        assert_eq!(fs::read_to_string(&path)?, "hello");
        tracker.update(&mut state, false, false, now);
        assert_eq!(fs::read_to_string(&path)?, "hello world");
        assert!(state.active_doc().unwrap().is_dirty());
        Ok(())
    }
}
