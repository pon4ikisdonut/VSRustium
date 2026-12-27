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

enum Choice {
    Current,
    Incoming,
    Both,
}

fn accept(doc: &mut EditorDocument, text: &str, conflict: &Conflict<'_>, choice: Choice) {
    let start = text[..conflict.start].chars().count();
    let replacement = match choice {
        Choice::Current => conflict.current.to_owned(),
        Choice::Incoming => conflict.incoming.to_owned(),
        Choice::Both => format!("{}{}", conflict.current, conflict.incoming),
    };
    doc.apply_ops(
        vec![EditOp::new(start, conflict.original.to_owned(), replacement)],
        vec![Cursor::collapsed(start)],
        EditGroup::Command,
    );
}

fn code(ui: &mut egui::Ui, source: &str) {
    if source.is_empty() {
        ui.weak("(empty)");
    } else {
        ui.add(egui::Label::new(egui::RichText::new(source).monospace()).wrap());
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &egui::Context) {
    let id = egui::Id::new(("merge-editor", state.active_tab));
    let mut index = ctx.data(|d| d.get_temp::<usize>(id)).unwrap_or_default();
    let mut resolved = false;
    let dialog = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 70.).clamp(240., 1120.));
        ui.heading("Merge Editor");
        let done = ui.button("Close").clicked();
        let Some(doc) = state.active_doc_mut() else {
            ui.label("Open a file containing Git conflicts.");
            return done;
        };
        let source = doc.buffer.text();
        let Some(items) = conflicts(&source) else {
            ui.label(
                "Incomplete or nested conflict markers. Edit them manually before continuing.",
            );
            return done;
        };
        if items.is_empty() {
            ui.label("No remaining conflicts. Save the file to keep your changes.");
            return done;
        }
        index = index.min(items.len() - 1);
        ui.horizontal(|ui| {
            if ui.add_enabled(index > 0, egui::Button::new("Previous")).clicked() {
                index -= 1;
            }
            if ui.add_enabled(index + 1 < items.len(), egui::Button::new("Next")).clicked() {
                index += 1;
            }
            ui.label(format!(
                "Conflict {} of {} · Line {}",
                index + 1,
                items.len(),
                items[index].line
            ));
        });
        let item = &items[index];
        ui.separator();
        let mut choice = None;
        ui.horizontal_wrapped(|ui| {
            for (name, action) in [
                ("Accept Current", Choice::Current),
                ("Accept Incoming", Choice::Incoming),
                ("Accept Both", Choice::Both),
            ] {
                if ui.button(name).clicked() {
                    choice = Some(action);
                }
            }
        });
        egui::ScrollArea::vertical()
            .id_salt((id, index, doc.version))
            .max_height((ctx.screen_rect().height() - 225.).max(60.))
            .show(ui, |ui| {
                ui.columns(2, |cols| {
                    cols[0].strong(format!("Current · {}", item.left));
                    cols[1].strong(format!("Incoming · {}", item.right));
                    code(&mut cols[0], item.current);
                    code(&mut cols[1], item.incoming);
                });
                if let Some(base) = item.base {
                    ui.collapsing("Common ancestor", |ui| code(ui, base));
                }
            });
        if let Some(action) = choice {
            accept(doc, &source, item, action);
            resolved = true;
        }
        done
    });
    if resolved {
        state.invalidate_snippet_session();
    }
    if dialog.inner || dialog.should_close() {
        state.overlay = Overlay::None;
        ctx.data_mut(|d| d.remove::<usize>(id));
    } else {
        ctx.data_mut(|d| d.insert_temp(id, index));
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
        for (choice, expected) in [
            (Choice::Both, "ours\ntheirs\n"),
            (Choice::Current, "ours\n"),
            (Choice::Incoming, "theirs\n"),
        ] {
            let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, &src);
            accept(&mut doc, &src, &items[1], choice);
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
}
