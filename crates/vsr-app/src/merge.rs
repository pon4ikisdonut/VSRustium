//! Interactive, in-buffer resolution of Git and diff3 conflict markers.
use crate::state::{Overlay, VsrAppState};
use vsr_editor::{Cursor, EditGroup, EditOp, EditorDocument};

struct Conflict<'a> {
    start: usize,
    line: usize,
    original: &'a str,
    current: &'a str,
    incoming: &'a str,
    base: Option<&'a str>,
    left: &'a str,
    right: &'a str,
}

fn marker<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let tail = line.trim_end().strip_prefix(prefix)?;
    (tail.is_empty() || tail.starts_with(' ')).then(|| tail.trim())
}

fn conflicts(text: &str) -> Option<Vec<Conflict<'_>>> {
    let mut result = Vec::new();
    let mut lines = text.split_inclusive('\n').enumerate();
    let mut pos = 0;
    while let Some((line, head)) = lines.next() {
        let start = pos;
        pos += head.len();
        let Some(left) = marker(head, "<<<<<<<") else { continue };
        let current = pos;
        let mut ancestor = None;
        let mut divider = None;
        loop {
            let (_, row) = lines.next()?;
            let at = pos;
            pos += row.len();
            if marker(row, "<<<<<<<").is_some() {
                return None;
            }
            if marker(row, "|||||||").is_some() {
                if ancestor.is_some() || divider.is_some() {
                    return None;
                }
                ancestor = Some((at, pos));
            } else if row.trim_end() == "=======" {
                if divider.is_some() {
                    return None;
                }
                divider = Some((at, pos));
            } else if let Some(right) = marker(row, ">>>>>>>") {
                let (separator, incoming) = divider?;
                result.push(Conflict {
                    start,
                    line: line + 1,
                    original: &text[start..pos],
                    current: &text[current..ancestor.map_or(separator, |pair| pair.0)],
                    incoming: &text[incoming..at],
                    base: ancestor.map(|(_, offset)| &text[offset..separator]),
                    left,
                    right,
                });
                break;
            }
        }
    }
    Some(result)
}

#[derive(Clone, Default)]
struct Session {
    index: usize,
    version: u64,
    undo: Vec<usize>,
    draft: Option<String>,
}

fn has_marker(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim();
        ["<<<<<<<", "|||||||", "=======", ">>>>>>>"].iter().any(|m| line.starts_with(m))
    })
}

/// Keep manual edits within the selected hunk, preserving the following line boundary.
fn apply(doc: &mut EditorDocument, text: &str, item: &Conflict<'_>, result: &str) -> bool {
    if has_marker(result) || doc.buffer.text() != text {
        return false;
    }
    let mut replacement = result.replace("\r\n", "\n");
    if item.original.ends_with('\n') && !replacement.is_empty() && !replacement.ends_with('\n') {
        replacement.push('\n');
    }
    if item.original.contains("\r\n") {
        replacement = replacement.replace('\n', "\r\n");
    }
    let start = text[..item.start].chars().count();
    doc.apply_ops(
        vec![EditOp::new(start, item.original.to_owned(), replacement)],
        vec![Cursor::collapsed(start)],
        EditGroup::Command,
    );
    true
}

fn pane(ui: &mut egui::Ui, title: &str, label: &str, source: &str, height: f32) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.strong(title);
        if !label.is_empty() {
            ui.weak(label);
        }
        egui::ScrollArea::vertical().id_salt(title).max_height(height).show(ui, |ui| {
            ui.set_min_height(height);
            if source.is_empty() {
                ui.weak("(empty)");
            } else {
                ui.add(egui::Label::new(egui::RichText::new(source).monospace()).wrap());
            }
        });
    });
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &egui::Context) {
    let id = egui::Id::new(("merge-editor", state.active_tab));
    let mut session = ctx.data(|d| d.get_temp::<Session>(id)).unwrap_or_default();
    let mut changed = false;
    let mut finish = false;
    let dialog = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 70.).clamp(240., 1240.));
        let close = ui
            .horizontal(|ui| {
                ui.heading("Merge Editor");
                ui.button("Close").clicked()
            })
            .inner;
        let Some(doc) = state.active_doc_mut() else {
            ui.label("Open a file containing Git conflicts.");
            return close;
        };
        if session.version != doc.version {
            session = Session { version: doc.version, ..Default::default() };
        }
        let source = doc.buffer.text();
        let Some(items) = conflicts(&source) else {
            ui.label(
                "Incomplete or nested conflict markers. Edit them manually before continuing.",
            );
            return close;
        };
        let mut undo = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} unresolved", items.len()));
            undo = ui
                .add_enabled(
                    !session.undo.is_empty() && session.draft.is_none(),
                    egui::Button::new("Undo Resolution"),
                )
                .clicked();
            finish = ui
                .add_enabled(
                    items.is_empty() && !has_marker(&source) && doc.path.is_some(),
                    egui::Button::new("Save and Finish"),
                )
                .on_hover_text("Save the resolved file without staging it")
                .clicked();
        });
        if undo {
            if doc.undo() {
                session.index = session.undo.pop().unwrap_or_default();
                session.version = doc.version;
                changed = true;
            }
            return close;
        }
        if items.is_empty() {
            if has_marker(&source) {
                ui.label(
                    "Possible conflict markers remain. Check the file manually before saving.",
                );
            } else {
                ui.label("No remaining conflicts. Review the result before saving.");
            }
            let height = (ctx.screen_rect().height() - 190.).max(60.);
            pane(ui, "Result", "", &source, height);
            return close;
        }
        session.index = session.index.min(items.len() - 1);
        ui.horizontal_wrapped(|ui| {
            let navigate = session.draft.is_none();
            if ui
                .add_enabled(navigate && session.index > 0, egui::Button::new("Previous"))
                .clicked()
            {
                session.index -= 1;
            }
            if ui
                .add_enabled(navigate && session.index + 1 < items.len(), egui::Button::new("Next"))
                .clicked()
            {
                session.index += 1;
            }
            ui.label(format!(
                "Conflict {} of {} · Line {}",
                session.index + 1,
                items.len(),
                items[session.index].line
            ));
        });
        let item = &items[session.index];
        let height = ((ctx.screen_rect().height() - 340.) / 2.).clamp(52., 350.);
        let key = (id, session.index, doc.version);
        ui.push_id(key, |ui| {
            ui.columns(if item.base.is_some() { 3 } else { 2 }, |cols| {
                pane(&mut cols[0], "Current", item.left, item.current, height);
                if let Some(base) = item.base {
                    pane(&mut cols[2], "Base", "Common ancestor", base, height);
                }
                pane(&mut cols[1], "Incoming", item.right, item.incoming, height);
            });
        });
        let mut result = session.draft.take().unwrap_or_else(|| item.current.to_owned());
        ui.horizontal_wrapped(|ui| {
            if ui.button("Use Current").clicked() {
                result = item.current.to_owned();
            }
            if ui.button("Use Incoming").clicked() {
                result = item.incoming.to_owned();
            }
            if ui.button("Use Both").clicked() {
                result = format!("{}{}", item.current, item.incoming);
            }
            if let Some(base) = item.base {
                if ui.button("Use Base").clicked() {
                    result = base.to_owned();
                }
            }
        });
        ui.strong("Result · edit this conflict");
        egui::ScrollArea::vertical().id_salt(("result", key)).max_height(height).show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut result)
                    .id_salt(key)
                    .code_editor()
                    .desired_rows(5)
                    .desired_width(f32::INFINITY),
            );
        });
        let safe = !has_marker(&result);
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(safe, egui::Button::new("Apply Resolution")).clicked()
                && apply(doc, &source, item, &result)
            {
                session.undo.push(session.index);
                session.version = doc.version;
                changed = true;
            }
            if !safe {
                ui.label("Remove conflict markers before applying.");
            } else if !changed && result != item.current {
                ui.weak("Apply or reset before navigating.");
                if ui.button("Reset").clicked() {
                    result = item.current.to_owned();
                }
                if result != item.current {
                    session.draft = Some(result);
                }
            }
        });
        close
    });
    if changed {
        state.invalidate_snippet_session();
        ctx.request_repaint();
    }
    let saved = finish && state.active_tab.is_some_and(|tab| state.save_tab(tab));
    if saved || dialog.inner || dialog.should_close() {
        state.overlay = Overlay::None;
        ctx.data_mut(|d| d.remove::<Session>(id));
    } else {
        ctx.data_mut(|d| d.insert_temp(id, session));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use vsr_core::{DocumentId, LanguageId};

    #[test]
    fn resolves_one_hunk_with_unicode_and_undo() {
        let first = "猫\n<<<<<<< HEAD\na\n=======\nb\n>>>>>>> topic\n";
        let src = format!(
            "{first}<<<<<<< HEAD\nours\n||||||| parent\nbase\n=======\ntheirs\n>>>>>>> branch"
        );
        let items = conflicts(&src).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].base, Some("base\n"));
        for expected in ["ours\ntheirs\n", "ours\n", "theirs\n"] {
            let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, &src);
            assert!(apply(&mut doc, &src, &items[1], expected));
            assert_eq!(doc.buffer.text(), format!("{first}{expected}"));
            doc.undo();
            assert_eq!(doc.buffer.text(), src);
        }
    }

    #[test]
    fn handles_deletions_and_rejects_broken_markers() {
        let items = conflicts("<<<<<<<\r\n=======\r\nnew\r\n>>>>>>>\r\n").unwrap();
        assert_eq!(items[0].current, "");
        assert_eq!(items[0].incoming, "new\r\n");
        assert!(conflicts("<<<<<<<\n<<<<<<<\n=======\n>>>>>>>").is_none());
        assert!(conflicts("<<<<<<<\n=======\n").is_none());
        assert!(conflicts("<<<<<<<\n>>>>>>>").is_none());
    }

    #[test]
    fn rejects_stale_and_unresolved_results_and_preserves_surrounding_lines() {
        let src = "<<<<<<< HEAD\na\n=======\nb\n>>>>>>> branch\nafter";
        let items = conflicts(src).unwrap();
        let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, src);
        assert!(!apply(&mut doc, src, &items[0], "<<<<<<< left"));
        assert!(!apply(&mut doc, src, &items[0], "x\n=======\ny"));
        assert!(!apply(&mut doc, "stale", &items[0], "ok"));
        assert_eq!(doc.buffer.text(), src);
        assert!(apply(&mut doc, src, &items[0], "custom"));
        assert_eq!(doc.buffer.text(), "custom\nafter");
        assert!(doc.undo());
        assert!(apply(&mut doc, src, &items[0], ""));
        assert_eq!(doc.buffer.text(), "after");
    }

    #[test]
    fn successive_resolutions_are_independently_undoable() {
        let src = "<<<<<<<\na\n=======\nb\n>>>>>>>\n".repeat(2);
        let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, &src);
        for chosen in ["first", "second"] {
            let text = doc.buffer.text();
            assert!(apply(&mut doc, &text, &conflicts(&text).unwrap()[0], chosen));
        }
        assert_eq!(doc.buffer.text(), "first\nsecond\n");
        assert!(doc.undo());
        assert_eq!(conflicts(&doc.buffer.text()).unwrap().len(), 1);
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), src);
    }
}
