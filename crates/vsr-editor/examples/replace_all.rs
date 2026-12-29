//! Run with `cargo run --release --locked -p vsr-editor --example replace_all`.
//! Time search, planning and applying one Replace All command on a warm buffer.
//! Keep fixture building, verification, Undo, destruction and rendering outside
//! the measured interval. Run unchanged against the earlier implementation.
use std::time::Instant;

use vsr_core::{DocumentId, LanguageId};
use vsr_editor::{EditorDocument, FindOptions};

fn main() -> vsr_editor::Result<()> {
    for per_line in [1, 128] {
        let n = 8192;
        let source = format!("{}\r\n", "δ alpha ".repeat(per_line)).repeat(n / per_line);
        let expected = source.replace("alpha", "βeta");
        let options =
            FindOptions { query: "alpha".into(), case_sensitive: true, ..Default::default() };
        let mut elapsed = Vec::new();
        let mut entries = None;
        for i in 0..=21 {
            let mut doc =
                EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, &source);
            let start = Instant::now();
            let count = doc.replace_all(&options, "βeta")?;
            let time = start.elapsed();
            assert_eq!(count, n);
            let journal = doc.take_journal().len();
            assert_eq!(*entries.get_or_insert(journal), journal);
            assert_eq!(doc.take_pending_syntax_edits().len(), journal);
            assert_eq!(doc.buffer.text(), expected);
            assert!(doc.undo());
            assert_eq!(doc.buffer.text(), source);
            if i != 0 {
                elapsed.push(time);
            }
        }
        elapsed.sort_unstable();
        println!(
            "rows={} hits={} edits={} median_us={} p95_us={} samples={}",
            n / per_line,
            n,
            entries.unwrap_or_default(),
            elapsed[10].as_micros(),
            elapsed[19].as_micros(),
            elapsed.len()
        );
    }
    Ok(())
}
