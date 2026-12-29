use vsr_core::{DocumentId, LanguageId, Position};
use vsr_editor::{Cursor, EditorDocument, FindOptions, Result};

fn doc(text: &str) -> EditorDocument {
    EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, text)
}

#[test]
fn occurrence_caret_selects_complete_case_sensitive_identifiers_and_undo_restores_all() -> Result<()>
{
    let source = "Σ2 Σ20 _Σ2 Σ2\raΣ2\r\nσ2.Σ2\u{2028}Σ2!";
    let mut d = doc(source);
    d.set_cursor_position(Position::new(0, 2));
    let version = d.version;
    assert!(d.select_all_occurrences()?);
    assert_eq!(d.version, version);
    let selected = d.cursors.clone();
    assert_eq!(selected.len(), 4);
    assert!(!d.is_dirty());
    d.insert_text("Ω");
    assert_eq!(d.buffer.text(), "Ω Σ20 _Σ2 Ω\raΣ2\r\nσ2.Ω\u{2028}Ω!");
    assert!(d.undo());
    assert_eq!(d.cursors, selected);
    assert_eq!(d.buffer.text(), source);
    let mut blank = doc("     . ");
    assert!(!blank.select_all_occurrences()?);
    Ok(())
}

#[test]
fn occurrence_reverse_multiline_literal_preserves_adjacent_matches_and_seed_overlap() -> Result<()>
{
    let needle = "🚀\r\nλ";
    let segment = "a".repeat(982);
    let mut d = doc(&format!("{segment}{needle}{needle}..{needle}"));
    d.cursors = vec![Cursor::selection(990, 986)];
    assert!(d.select_all_occurrences()?);
    assert_eq!(
        d.cursors,
        [(986, 982), (990, 986), (996, 992)].map(|(a, h)| Cursor::selection(a, h))
    );
    d.insert_text("|");
    assert_eq!(d.buffer.text(), format!("{segment}||..|"));
    let mut d = doc("aaaaa");
    d.cursors = vec![Cursor::selection(1, 3)];
    assert!(d.select_all_occurrences()?);
    assert_eq!(d.cursors, [Cursor::selection(1, 3), Cursor::selection(3, 5)]);
    assert!(!d.try_add_next_occurrence()?);
    Ok(())
}

#[test]
fn occurrence_literal_stream_matches_an_independent_search_in_both_gaps() -> Result<()> {
    // All six-character binary inputs, all non-empty literal seeds.
    for n in 0..64 {
        let s = format!("{n:06b}");
        let mut d = doc(&s);
        for start in 0..s.len() {
            for end in start + 1..=s.len() {
                let pattern = &s[start..end];
                let seed = Cursor::selection(start, end);
                d.cursors = vec![seed];
                d.select_all_occurrences()?;
                let expected = s[..start]
                    .match_indices(pattern)
                    .map(|(i, _)| Cursor::selection(i, i + pattern.len()))
                    .chain([seed])
                    .chain(
                        s[end..]
                            .match_indices(pattern)
                            .map(|(i, _)| Cursor::selection(end + i, end + i + pattern.len())),
                    )
                    .collect::<Vec<_>>();
                assert_eq!(d.cursors, expected, "{s} {start}..{end}");
            }
        }
    }
    Ok(())
}

#[test]
fn occurrence_limits_overlap_and_mixed_cursors_fail_without_partial_changes() -> Result<()> {
    let mut d = doc(&"x".repeat(200_000));
    d.cursors = vec![Cursor::selection(1, 2)];
    let before = d.cursors.clone();
    assert!(d.select_all_occurrences().is_err());
    assert_eq!(d.cursors, before);
    assert!(d.try_add_next_occurrence()?);
    assert_eq!(d.cursors.len(), 2);
    d.select_all();
    let before = d.cursors.clone();
    assert!(d.select_all_occurrences().is_err());
    assert!(d.try_add_next_occurrence().is_err());
    assert_eq!(d.cursors, before);
    d.set_cursor_position(Position::new(0, 100_000));
    assert!(d.select_all_occurrences().is_err());
    let mut d = doc("one two one");
    d.cursors = vec![Cursor::selection(0, 3), Cursor::selection(4, 7)];
    let before = d.cursors.clone();
    assert!(d.select_all_occurrences().is_err());
    assert_eq!(d.cursors, before);
    let mut d = doc(&"x".repeat(512));
    d.cursors = vec![Cursor::selection(1, 2)];
    assert!(d.select_all_occurrences()?);
    assert_eq!(d.cursors.len(), 512);
    assert!(!d.try_add_next_occurrence()?);
    Ok(())
}

#[test]
fn occurrence_find_validates_zero_width_offsets_order_and_crlf_before_selecting() -> Result<()> {
    let mut d = doc("abc\r\n🦀\nend");
    let hits =
        d.find_matches(&FindOptions { query: "^".into(), use_regex: true, ..Default::default() })?;
    assert!(!d.select_find_matches(&[])?);
    assert!(d.select_find_matches(&hits)?);
    assert!(d.select_find_matches(&hits)?);
    assert_eq!(d.cursors, [0, 5, 7].map(Cursor::collapsed));
    d.insert_text("!");
    assert_eq!(d.buffer.text(), "!abc\r\n!🦀\n!end");
    assert!(d.undo());
    let before = d.cursors.clone();
    for query in ["\\r", "\\n"] {
        let invalid = d.find_matches(&FindOptions {
            query: query.into(),
            use_regex: true,
            ..Default::default()
        })?;
        assert!(d.select_find_matches(&invalid).is_err());
    }
    let mut other = hits.clone();
    other.reverse();
    assert!(d.select_find_matches(&other).is_err());
    other.reverse();
    other[1].byte_end += 1;
    assert!(d.select_find_matches(&other).is_err());
    assert!(d.select_find_matches(&[hits[0].clone(), hits[0].clone()]).is_err());
    assert_eq!(d.cursors, before);
    Ok(())
}
