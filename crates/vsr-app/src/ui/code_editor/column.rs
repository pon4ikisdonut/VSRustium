//! Column drags use the painted rows, including continuations but never the
//! interior of a fold. The gesture belongs to the pane that took the press.
use super::rows::{Geometry, Row, View};
use egui::{Event, Id, Key, PointerButton, Pos2, Ui};
use std::sync::Arc;
use vsr_editor::{Cursor, EditorDocument, TextBuffer};

#[derive(Clone)]
enum Gesture {
    Active { document: Id, start: Row, column: f32, add: bool, previous: Arc<Vec<Cursor>> },
    Cancelled,
}

// Escape can end egui's drag before the editor sees a pointer response.
// The input queue also delivers it separately from the next button release.
// Give the originating pane a chance to roll back before ordinary key handling.
pub(super) fn interrupted(ui: &Ui) -> bool {
    ui.input(|i| !i.focused || i.key_pressed(Key::Escape))
        && ui.data(|d| {
            matches!(
                d.get_temp::<Gesture>(ui.id().with("column-drag")),
                Some(Gesture::Active { .. })
            )
        })
}

// A rectangle may cover real text on only one row. Escape should still
// collapse it, without changing how unrelated single selections behave.
#[derive(Clone, Copy)]
struct Single(Id, Cursor);

pub(super) fn single_selection(ui: &Ui, doc: &EditorDocument) -> bool {
    let slot = ui.id().with("column-drag");
    ui.data_mut(|d| {
        let single = d.get_temp::<Single>(slot);
        d.remove::<Single>(slot);
        single.is_some_and(|Single(stamp, cursor)| {
            stamp == Id::new((doc.id, doc.version)) && doc.cursors.as_slice() == [cursor]
        })
    })
}

const LIMIT: usize = 512 * 1024;

fn select(
    buffer: &TextBuffer,
    rows: &[Row],
    anchor: f32,
    head: f32,
    tab: usize,
) -> Option<Vec<Cursor>> {
    // Limit both the number of cursors and the prefix walked by Row::hit
    // when a minified document is scrolled far to the right.
    if rows.len() > 512 {
        return None;
    }
    let mut budget = LIMIT;
    let mut cursors = Vec::with_capacity(rows.len());
    let same_cell = head.round() as usize == anchor.round() as usize;
    for row in rows {
        budget = budget.checked_sub((row.end - row.start).min(anchor.max(head).ceil() as usize))?;
        // Row::hit already chooses the nearest stop. Rounding before that
        // second comparison can put the caret on the wrong side of a tab.
        let a = row.hit(buffer, anchor, tab);
        let b = if head.to_bits() == anchor.to_bits() { a } else { row.hit(buffer, head, tab) };
        // A nonempty rectangle only replaces text it actually covers. Zero
        // width creates carets, clamping short lines to their real EOL.
        if a == b && (!same_cell || !row.owns(a - buffer.line_to_char(row.line))) {
            continue;
        }
        cursors.push(Cursor::selection(a, b));
    }
    // Both endpoints can round to one cell yet straddle a tab's midpoint.
    // In that case don't insert on rows without a selected character.
    if same_cell && cursors.iter().any(|c| !c.is_collapsed()) {
        cursors.retain(|c| !c.is_collapsed());
    }
    Some(cursors)
}

pub(super) fn interact(
    ui: &Ui,
    doc: &mut EditorDocument,
    geometry: Geometry,
    view: &View,
) -> Result<bool, &'static str> {
    let slot = ui.id().with("column-drag");
    let (press, down, clicked, pos) = ui.input(|input| {
        let press = input.events.iter().find_map(|event| match event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            } => Some((*pos, *modifiers)),
            _ => None,
        });
        (
            press,
            input.pointer.primary_down(),
            input.pointer.primary_clicked(),
            input.pointer.interact_pos(),
        )
    });
    let tab = doc.tab_size.max(1);
    let stamp = Id::new((doc.id, doc.version));
    let rect = geometry.editor;
    let left = rect.left() + geometry.gutter;
    let column = |pos: Pos2| {
        ((pos.x.clamp(left.min(rect.right()), rect.right()) - left - 6. + doc.scroll.offset_x)
            / geometry.cell)
            .max(0.)
    };
    let row_at = |pos: Pos2| ((pos.y - rect.top()) / geometry.line_height).floor().max(0.) as usize;
    let first = view.headers().len();
    let mut gesture = if let Some((origin, mods)) = press {
        ui.data_mut(|d| {
            d.remove::<Gesture>(slot);
            d.remove::<Single>(slot);
        });
        if !mods.alt
            || mods.ctrl
            || mods.command
            || mods.mac_cmd
            || !rect.contains(origin)
            || origin.x < left
            || row_at(origin) < first
        {
            return Ok(false);
        }
        let start = match view.rows.get(row_at(origin)) {
            Some(&row) => row,
            // Match normal clicks below EOF without falling through to
            // plain selection on release and discarding existing cursors.
            None if !mods.shift && !view.rows.is_empty() => {
                let last = view.rows[view.rows.len() - 1];
                Row { start: last.end, ..last }
            }
            _ => {
                if down {
                    ui.data_mut(|d| d.insert_temp(slot, Gesture::Cancelled));
                }
                return Ok(true);
            }
        };
        doc.history.break_coalesce();
        Gesture::Active {
            document: stamp,
            start,
            column: column(origin),
            add: !mods.shift,
            previous: Arc::new(doc.cursors.clone()),
        }
    } else {
        let Some(gesture) = ui.data(|d| d.get_temp::<Gesture>(slot)) else { return Ok(false) };
        gesture
    };
    let mut result = Ok(true);
    if let Gesture::Active { document, start, column: anchor, add, previous } = &gesture {
        let cancel = ui.input_mut(|input| {
            let escape = *document == stamp && input.key_pressed(Key::Escape);
            if escape {
                input.events.retain(|e| !matches!(e, Event::Key { key: Key::Escape, .. }));
            }
            escape || !input.focused
        });
        if *document != stamp {
            gesture = Gesture::Cancelled;
        } else if cancel || view.folds_pending(doc) {
            doc.cursors.clone_from(previous);
            gesture = Gesture::Cancelled;
            if !cancel {
                result = Err("Wait for folding to finish, then select again.");
            }
        } else if *add {
            if clicked {
                if (start.end - start.start).min(anchor.ceil() as usize) > LIMIT {
                    ui.data_mut(|d| d.remove::<Gesture>(slot));
                    return Err("Selection is too large. Try a smaller column.");
                }
                let at = start.hit(&doc.buffer, *anchor, tab);
                let duplicate = doc.cursors.iter().position(|c| c.is_collapsed() && c.head == at);
                if let Some(index) = duplicate.filter(|_| doc.cursors.len() > 1) {
                    doc.cursors.remove(index);
                } else {
                    doc.add_cursor_char(at);
                }
            }
        } else if let Some(pos) = pos {
            // Clamp at the last painted row (View includes one lookahead).
            // If scrolling or refolding hid the anchor, abort instead of
            // filling a range with text the user could not see.
            let end = view.rows.len().min(geometry.paint_rows() - 1);
            let visible = view.rows.get(first..end).unwrap_or_default();
            let selection = visible
                .iter()
                .position(|row| row == start)
                .ok_or("Selection cancelled because the first row is no longer visible.")
                .and_then(|a| {
                    let b = row_at(pos).saturating_sub(first).min(visible.len() - 1);
                    select(&doc.buffer, &visible[a.min(b)..=a.max(b)], *anchor, column(pos), tab)
                        .ok_or("Selection is too large. Try a smaller rectangle.")
                });
            match selection {
                Ok(mut selection) => {
                    if selection.is_empty() {
                        selection.push(Cursor::collapsed(start.hit(&doc.buffer, *anchor, tab)));
                    }
                    if !down && selection.len() == 1 && !selection[0].is_collapsed() {
                        ui.data_mut(|d| d.insert_temp(slot, Single(stamp, selection[0])));
                    }
                    doc.cursors = selection;
                }
                Err(message) => {
                    doc.cursors.clone_from(previous);
                    gesture = Gesture::Cancelled;
                    result = Err(message);
                }
            }
        }
    }
    ui.data_mut(|data| {
        if down {
            data.insert_temp(slot, gesture);
        } else {
            data.remove::<Gesture>(slot);
        }
    });
    result
}

#[test]
fn column_drag_straddling_a_tab_never_inserts_on_unselected_rows() {
    let buffer = TextBuffer::from_text("\txyz\n1234");
    let first = Row { line: 0, start: 0, end: 4, last: true };
    let rows = [first, Row { line: 1, ..first }];
    assert_eq!(select(&buffer, &rows, 1.75, 2.25, 4).unwrap(), [Cursor::selection(0, 1)]);
    assert_eq!(select(&buffer, &rows, 2.25, 1.75, 4).unwrap(), [Cursor::selection(1, 0)]);
}

#[test]
fn column_drag_bounds_hit_testing_without_copying_minified_lines() {
    let buffer = TextBuffer::from_text(&"x".repeat(1_000_000));
    let line = Row { line: 0, start: 0, end: buffer.len_chars(), last: true };
    assert_eq!(select(&buffer, &[line], 2., 8., 4).unwrap(), [Cursor::selection(2, 8)]);
    assert!(select(&buffer, &[line], 900_000., 900_010., 4).is_none());
    assert!(select(&buffer, &[line; 513], 0., 4., 4).is_none());
}
