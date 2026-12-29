use vsr_editor::{FindEngine, FindMatch, FindOptions, Result, TextBuffer};

fn reference(hits: &[FindMatch], caret: usize) -> Option<usize> {
    hits.iter().position(|m| m.char_start >= caret)
}

#[test]
fn find_index_one_off_navigation_matches_the_full_non_overlapping_scan() -> Result<()> {
    let b = TextBuffer::from_text("δδδ 🦀\r\nδδδ");
    for query in ["δδ", "$", "^", r"\b", "🦀", "miss", ""] {
        let opts = FindOptions { query: query.into(), use_regex: true, ..Default::default() };
        let hits = FindEngine::find_all(&b, &opts)?;
        for caret in (0..=b.len_chars()).chain([usize::MAX]) {
            for wrap in [false, true] {
                let next = hits.iter().find(|m| m.char_start >= caret).or_else(|| {
                    if wrap {
                        hits.first()
                    } else {
                        None
                    }
                });
                let previous = hits.iter().rev().find(|m| m.char_start < caret).or_else(|| {
                    if wrap {
                        hits.last()
                    } else {
                        None
                    }
                });
                assert_eq!(
                    FindEngine::find_next(&b, &opts, caret, wrap)?.as_ref(),
                    next,
                    "{query} / {caret} / {wrap}"
                );
                assert_eq!(
                    FindEngine::find_prev(&b, &opts, caret, wrap)?.as_ref(),
                    previous,
                    "{query} / {caret} / {wrap}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn find_index_agrees_with_materialized_results_across_checkpoints_and_unicode() -> Result<()> {
    let source = format!(
        "{}{}{}",
        "☃ \tδ42 Δ007\r\n🦀\ré\u{301}\u{2028}".repeat(88),
        "b".repeat(16500),
        "δ8\n"
    );
    let b = TextBuffer::from_text(&source);
    for pattern in [
        r"δ\d+",
        r"^",
        r"$",
        r"\b",
        r"[0-9]+|🦀\r|é",
        r"\s+",
        r"b+",
        r"δ|b{128}",
        r"not-found",
        r"",
    ] {
        let options = FindOptions { query: pattern.into(), use_regex: true, ..Default::default() };
        let expected = FindEngine::find_all(&b, &options)?;
        let hits = FindEngine::index(&b, &options)?;
        assert_eq!(hits.len(), expected.len(), "{pattern}");
        assert_eq!(hits.is_empty(), expected.is_empty());
        assert_eq!(hits.iter_from_char(0).count(), hits.len());
        assert!(hits.get(&b, usize::MAX).is_none());
        assert!(hits.get(&b, expected.len()).is_none());
        let probe = |pos| {
            assert_eq!(
                hits.at_or_after(pos).map(|p| p.0),
                reference(&expected, pos),
                "{pattern} at {pos}"
            );
            assert_eq!(
                hits.iter_from_char(pos).next().map(|p| p.0),
                expected.iter().position(|m| m.char_end >= pos)
            );
        };
        probe(0);
        probe(b.len_chars());
        probe(usize::MAX);
        for (i, m) in expected.iter().enumerate() {
            assert_eq!(hits.get(&b, i).as_ref(), Some(m), "{pattern} at {i}");
            if i % 31 == 0 || i % 64 <= 1 {
                probe(m.char_start);
                probe(m.char_end);
                probe(m.char_start.saturating_sub(1));
            }
        }
    }
    let invalid = FindOptions { query: "[".into(), use_regex: true, ..Default::default() };
    assert!(FindEngine::index(&b, &invalid).is_err());
    Ok(())
}

#[test]
fn find_index_keeps_every_dense_hit_and_seeks_to_the_last_match() -> Result<()> {
    let n = 262_144;
    let b = TextBuffer::from_text(&"Ж".repeat(n));
    let options = FindOptions { query: "Ж".into(), case_sensitive: true, ..Default::default() };
    let hits = FindEngine::index(&b, &options)?;
    assert_eq!(hits.len(), n);
    assert!(hits.allocated_bytes() <= 4 * n);
    for i in [0, 63, 64, 65, 123_457, n - 1] {
        assert_eq!(hits.at_or_after(i), Some((i, i..i + 1)));
        let hit = hits.get(&b, i).expect("dense hit");
        assert_eq!((hit.byte_start, hit.byte_end), (2 * i, 2 * i + 2));
    }
    assert!(hits.at_or_after(n).is_none());
    assert_eq!(hits.iter_from_char(n - 3).count(), 4);
    Ok(())
}
