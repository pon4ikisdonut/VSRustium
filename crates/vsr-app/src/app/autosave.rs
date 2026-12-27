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
        let mode = state.settings.files_auto_save;
        let blurred = self.window_focused && !window_focused;
        self.window_focused = window_focused;
        let active = state.active_tab.filter(|_| editor_focused);
        let previous = std::mem::replace(&mut self.focused_tab, active);
        if mode != AutoSave::AfterDelay {
            self.pending.clear();
        }
        if mode == AutoSave::Off
            || (mode == AutoSave::OnWindowChange && !blurred)
            || (mode == AutoSave::OnFocusChange && previous == active && !blurred)
            || matches!(state.overlay, Overlay::ConfirmQuit | Overlay::ConfirmCloseTab { .. })
        {
            return None;
        }
        let delay = Duration::from_millis(
            state
                .settings
                .extra
                .get("files.autoSaveDelay")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(1000),
        );
        let mut due = Vec::new();
        let mut wait = None;
        for tab in &state.tabs {
            let TabContent::Editor(doc) = &tab.content else { continue };
            let Some(path) = doc.path.as_ref() else { continue };
            if Some(tab.id) == self.protected_tab
                || !doc.is_dirty()
                || !state.file_snapshots.contains_key(path)
                || state.conflict_states.contains_key(path)
            {
                continue;
            }
            if mode == AutoSave::OnFocusChange && !blurred && previous != Some(tab.id) {
                continue;
            }
            if mode == AutoSave::AfterDelay {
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
                let remaining = delay.saturating_sub(now.saturating_duration_since(entry.changed));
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

    #[test]
    fn delay_restarts_on_edit_and_never_overwrites_an_external_change() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("notes.txt");
        fs::write(&path, "original")?;
        let mut state = VsrAppState::new(None, crate::LogBuffer::default())?;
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
        let mut state = VsrAppState::new(None, crate::LogBuffer::default())?;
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
