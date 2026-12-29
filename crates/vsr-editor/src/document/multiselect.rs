//! Keyboard commands share the editor's logical lines and character columns.
use super::{normalize_cursors, Cursor, EditorDocument, Position, Result};
use crate::error::EditorError;

mod occurrences;

const LIMIT: usize = 512;
const TOO_MANY: EditorError = EditorError::LineAction("This command supports up to 512 cursors.");

impl EditorDocument {
    /// Extend the set by one logical row. A short row clips a caret but does
    /// not lose the column for the next invocation. Never wrap at a file edge.
    pub fn add_vertical_cursors(&mut self, above: bool) -> Result<bool> {
        if self.cursors.len() > LIMIT {
            return Err(TOO_MANY);
        }
        let buffer = &self.buffer;
        let delta = if above { -1 } else { 1 };
        let translate = |pos: Position| {
            let line = pos.line.checked_add_signed(delta)?;
            (line < buffer.len_lines())
                .then(|| buffer.pos_to_char(Position::new(line, pos.character)))
        };
        let mut next = self.cursors.clone();
        for cursor in &self.cursors {
            let pos = cursor.head_position(buffer);
            let col = cursor.preferred_col.unwrap_or(pos.character);
            let Some(head) = translate(Position::new(pos.line, col)) else { continue };
            let anchor = if cursor.is_collapsed() {
                head
            } else {
                let Some(anchor) = translate(buffer.char_to_pos(cursor.anchor)) else { continue };
                anchor
            };
            next.push(Cursor { head, anchor, preferred_col: Some(col) });
        }
        self.commit_cursors(next)
    }

    /// Replace the selected text ranges with carets at their line ends.
    /// The last line contributes only its selected prefix. In particular,
    /// ending at column zero does not select the following line.
    pub fn add_cursors_to_line_ends(&mut self) -> Result<bool> {
        let buffer = &self.buffer;
        let mut next = Vec::new();
        for cursor in self.cursors.iter().filter(|c| !c.is_collapsed()) {
            let start = buffer.char_to_line(cursor.start());
            let end = buffer.char_to_pos(cursor.end());
            let count = end.line - start + usize::from(end.character > 0);
            if count > LIMIT - next.len() {
                return Err(TOO_MANY);
            }
            for line in start..end.line {
                let idx = buffer.line_to_char(line) + buffer.line_len_chars(line);
                next.push(Cursor::collapsed(idx));
            }
            if end.character > 0 {
                next.push(Cursor::collapsed(buffer.pos_to_char(end)));
            }
        }
        self.commit_cursors(next)
    }

    fn commit_cursors(&mut self, mut next: Vec<Cursor>) -> Result<bool> {
        if next.is_empty() {
            return Ok(false);
        }
        normalize_cursors(&mut next, &self.buffer);
        if next.len() > LIMIT {
            return Err(TOO_MANY);
        }
        if next.len() == self.cursors.len()
            && next.iter().zip(&self.cursors).all(|(a, b)| a.anchor == b.anchor && a.head == b.head)
        {
            return Ok(false);
        }
        self.cursors = next;
        self.history.break_coalesce();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_core::{DocumentId, LanguageId};

    fn document(text: &str) -> EditorDocument {
        EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, text)
    }

    #[test]
    fn cursor_vertical_repeats_through_short_lines_and_undo_restores_the_set() -> Result<()> {
        let initial = "α😀bc\r\nx\r\n1234";
        let mut doc = document(initial);
        doc.set_cursor_position(Position::new(0, 3));
        assert!(!doc.add_vertical_cursors(true)?);
        assert!(doc.add_vertical_cursors(false)?);
        assert!(doc.add_vertical_cursors(false)?);
        assert!(!doc.add_vertical_cursors(false)?);
        assert!(!doc.is_dirty());
        let positions = doc.cursors.clone();
        doc.insert_text("!");
        assert_eq!(doc.buffer.text(), "α😀b!c\r\nx!\r\n123!4");
        assert!(doc.undo());
        assert_eq!(doc.cursors, positions);
        assert_eq!(doc.buffer.text(), initial);
        assert!(doc.redo());
        assert_eq!(doc.buffer.text(), "α😀b!c\r\nx!\r\n123!4");
        Ok(())
    }

    #[test]
    fn cursor_vertical_reversed_ranges_and_file_edges() -> Result<()> {
        let mut doc = document("one\rtwo\u{2028}abc");
        doc.set_selection(Position::new(1, 2), Position::new(1, 1));
        assert!(doc.add_vertical_cursors(true)?);
        assert!(doc.add_vertical_cursors(false)?);
        assert_eq!(doc.cursors.len(), 3);
        assert!(doc.cursors.iter().all(Cursor::is_reversed));
        doc.insert_text("!");
        assert_eq!(doc.buffer.text(), "o!e\rt!o\u{2028}a!c");
        Ok(())
    }

    #[test]
    fn cursor_line_ends_respect_partial_last_line_empty_rows_and_direction() -> Result<()> {
        let mut doc = document("aa\r\n\r\nbb\r\n日end\r\ndone");
        assert!(!doc.add_cursors_to_line_ends()?);
        doc.cursors =
            vec![Cursor::selection(6, 1), Cursor::selection(7, 11), Cursor::collapsed(16)];
        let version = doc.version;
        assert!(doc.add_cursors_to_line_ends()?);
        assert_eq!(doc.cursors, [2, 4, 8, 11].map(Cursor::collapsed));
        assert_eq!(doc.version, version);
        doc.insert_text("!");
        assert_eq!(doc.buffer.text(), "aa!\r\n!\r\nbb!\r\n日!end\r\ndone");
        assert!(doc.undo());
        assert_eq!(doc.cursors, [2, 4, 8, 11].map(Cursor::collapsed));
        Ok(())
    }

    #[test]
    fn cursor_line_ends_reject_a_large_selection_before_changing_it() -> Result<()> {
        let mut doc = document(&"x\n".repeat(LIMIT + 1));
        doc.select_all();
        let selection = doc.cursors.clone();
        assert!(doc.add_cursors_to_line_ends().is_err());
        assert_eq!(doc.cursors, selection);
        doc.set_selection(Position::new(0, 0), Position::new(LIMIT, 0));
        assert!(doc.add_cursors_to_line_ends()?);
        let full = doc.cursors.clone();
        assert!(doc.add_vertical_cursors(false).is_err());
        assert_eq!(doc.cursors, full);
        Ok(())
    }
}
