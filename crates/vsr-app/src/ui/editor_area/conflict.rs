//! Actions for the revision currently shown in a file's conflict banner.
use crate::state::{ConflictState, TabContent, VsrAppState};
use crate::ui::review;
use egui::{Color32, Frame, Margin, RichText, Ui};

pub(super) fn show(state: &mut VsrAppState, ui: &mut Ui, index: usize) {
    let TabContent::Editor(doc) = &state.tabs[index].content else { return };
    let Some(path) = doc.path.as_ref() else { return };
    let Some(conflict) = state.conflict_state(path) else { return };
    let dirty = doc.is_dirty();
    let changed = matches!(conflict, ConflictState::Modified(_));
    let message = match conflict {
        ConflictState::Modified(_) if dirty => "File changed on disk. You have unsaved edits.",
        ConflictState::Modified(_) => "File changed on disk.",
        ConflictState::Deleted => "File deleted on disk. Use Save As to keep a copy.",
        ConflictState::Error(_) => "Could not check the file on disk.",
    };
    let revision = match conflict {
        ConflictState::Modified(disk) => Some((disk.mtime_unix_nanos, disk.size, disk.fnv1a_hash)),
        _ => None,
    };
    let path = path.to_owned();
    let id = state.tabs[index].id;
    let active = state.active_tab == Some(id);
    let error = if let ConflictState::Error(reason) = conflict {
        Some(review::text(reason).into_owned())
    } else {
        None
    };
    let p = &state.palette;
    let fg = p.foreground;
    let fill = if p.is_dark {
        Color32::from_rgba_unmultiplied(0x9E, 0x6A, 0x03, 50)
    } else {
        Color32::from_rgb(0xFF, 0xF0, 0xC0)
    };
    // A watcher update between pointer down and up must not approve
    // overwriting a different revision. Keep a separate ID for each tab too.
    ui.push_id(("disk-conflict", id, revision, dirty), |ui| {
        Frame::new().fill(fill).inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.x = 6.;
            ui.horizontal_wrapped(|ui| {
                let info = ui.label(RichText::new(message).size(12.).color(fg));
                if let Some(reason) = error {
                    info.on_hover_text(reason);
                }
                if changed && dirty {
                    let unavailable = if active {
                        crate::compare_saved::eligible(state).err()
                    } else {
                        Some("Focus this editor first.")
                    };
                    if ui.add_enabled(unavailable.is_none(), egui::Button::new("Compare").small())
                        .on_disabled_hover_text(unavailable.unwrap_or_default())
                        .on_hover_text("Compare your edits with the saved file")
                        .clicked()
                    {
                        crate::compare_saved::open(state, ui.ctx());
                    }
                } else if changed && ui.small_button("Reload").on_hover_text("Read the updated file from disk").clicked() {
                    state.reload_clean_buffer(&path);
                }
                if ui.small_button("Dismiss").on_hover_text("Keep the editor open. Save will check the file again.").clicked() {
                    state.clear_conflict(&path);
                }
                if changed && dirty && ui.small_button("Overwrite anyway")
                    .on_hover_text("Allow the next save, including Auto Save, to replace this disk revision.")
                    .clicked()
                {
                    state.overwrite_conflict_anyway(&path);
                }
            });
        });
    });
}
