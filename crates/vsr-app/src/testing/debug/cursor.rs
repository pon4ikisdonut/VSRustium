//! A cursor review is scoped to the saved definition, not the selected row.
use super::{
    check, ActivityView, Explorer, NotificationLevel, Overlay, Review, TestId, VsrAppState,
};
use crate::testing::{current, Source};
use egui::Context;
use std::path::Path;
use vsr_core::{DocumentId, LanguageId};

pub(crate) fn debug_at_cursor(state: &mut VsrAppState, ctx: &Context) {
    if crate::app::modal_input_active(state, ctx) {
        return;
    }
    let stored = crate::testing::explorer(state, ctx);
    let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
    model.reset_if_changed(state);
    model.debug_review = None;
    model.history.hide();
    state.active_view = ActivityView::Testing;
    state.sidebar_visible = true;
    match Review::resolve(&model, state, true) {
        Ok(review) => model.debug_review = Some(review),
        Err(error) => state.toast(NotificationLevel::Warning, error),
    }
    ctx.request_repaint();
}

#[derive(PartialEq)]
pub(super) struct Target {
    pub(super) source: Source,
    revision: [u8; 32],
    document: DocumentId,
    version: u64,
    caret: usize,
    selected_row: Option<usize>,
    filter: String,
}

fn eligible(model: &Explorer, state: &VsrAppState) -> Result<(), &'static str> {
    if state.debug.launch.reviewing() || state.debug.container.reviewing() {
        return Err("Finish the current debug launch review first.");
    }
    if !model.provider.uses_python() {
        return Err("Choose unittest or pytest in Test Explorer and Discover tests.");
    }
    current::eligible(model, state)?;
    if state.active_doc().is_none_or(|doc| doc.language != LanguageId::Python) {
        return Err("Open a saved Python test file.");
    }
    Ok(())
}

impl Target {
    pub(super) fn capture(model: &Explorer, state: &VsrAppState) -> Result<(TestId, Self), String> {
        eligible(model, state)?;
        let plan = current::Plan::at_cursor(model, state)?;
        let [id] = plan.selection.ids.as_slice() else {
            return Err("This definition has multiple cases. Select one in Test Explorer and use Debug Test.".into());
        };
        check(model, state, id)?;
        let cursor = plan.cursor.as_ref().ok_or(current::CHANGED)?;
        let doc = state.active_doc().ok_or(current::CHANGED)?;
        // Read at review and confirmation only. Polling compares the document
        // version, local discovery revision and caret without touching disk.
        plan.verify().map_err(|error| error.to_string())?;
        Ok((
            id.clone(),
            Self {
                source: Source { path: plan.path, line: cursor.line },
                revision: plan.revision,
                document: doc.id,
                version: doc.version,
                caret: doc.primary_cursor().head,
                selected_row: model.tree.selected_row(),
                filter: model.tree.filter.clone(),
            },
        ))
    }

    pub(super) fn current(&self, model: &Explorer, state: &VsrAppState, id: &TestId) -> bool {
        let Some(doc) = state.active_doc() else { return false };
        let Some(case) = model.tests.get(id) else { return false };
        eligible(model, state).is_ok()
            && check(model, state, id).is_ok()
            && state.overlay == Overlay::None
            && state.sidebar_visible
            && state.active_view == ActivityView::Testing
            && !model.history.visible()
            && self.selected_row == model.tree.selected_row()
            && self.filter == model.tree.filter
            && case.source.as_ref() == Some(&self.source)
            && case.python_revision.as_deref() == Some(&self.revision)
            && doc.id == self.document
            && doc.version == self.version
            && doc.path.as_ref() == Some(&self.source.path)
            && matches!(doc.cursors.as_slice(), [c] if c.is_collapsed() && c.head == self.caret)
    }

    pub(super) fn configure(&self, root: &Path, args: &mut Vec<String>) -> Result<(), String> {
        let relative = self
            .source
            .path
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .filter(|s| s.ends_with(".py") && !s.chars().any(char::is_control))
            .ok_or("Expected a local UTF-8 Python test path.")?;
        let digest = format!("{:x}", sha2::digest::Output::<sha2::Sha256>::from(self.revision));
        args[1] = "debug-cursor".into();
        args.extend([relative.to_owned(), digest, self.source.line.to_string()]);
        Ok(())
    }
}
