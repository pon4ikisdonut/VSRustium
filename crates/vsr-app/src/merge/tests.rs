use super::*;
use egui::{pos2, vec2, Event, RawInput, Rect};
use source::{Side, Source};
use vsr_core::{AppPaths, DocumentId, LanguageId};
use vsr_editor::{EditorDocument, TextBuffer};

const FIRST: &str = "<<<<<<< HEAD\nold\n=======\nnew\n>>>>>>> incoming\n";
const SECOND: &str = "<<<<<<< current\nours\n||||||| common\nbase\n=======\ntheirs\n>>>>>>> branch";

struct Project {
    state: VsrAppState,
    _temp: tempfile::TempDir,
}

impl Project {
    fn new(text: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let paths =
            AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"));
        let mut state =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
        state.new_untitled_tab();
        let doc = state.active_doc_mut().unwrap();
        *doc = EditorDocument::from_text(doc.id, None, LanguageId::Rust, text);
        state.overlay = Overlay::MergeEditor;
        Self { state, _temp: temp }
    }

    fn text(&self) -> String {
        self.state.active_doc().unwrap().buffer.text()
    }
}

fn edit(session: &mut Session, text: &str) {
    let draft = session.drafts.get_mut(&session.index).unwrap();
    draft.result = text.into();
    draft.edited(&session.source, session.source.hunks[session.index]);
}

#[test]
fn resolves_one_hunk_with_unicode_and_undo() {
    let first = format!("猫\n{FIRST}");
    let original = format!("{first}{SECOND}");
    let mut f = Project::new(&original);
    let mut s = Session::new(&f.state).unwrap();
    assert_eq!(s.source.hunks.len(), 2);
    s.navigate(1);
    let hunk = s.source.hunks[1];
    assert_eq!(hunk.label(&s.source, Side::Base), "common");
    for (choice, expected) in [
        (Pick::Current, "ours\n"),
        (Pick::Incoming, "theirs\n"),
        (Pick::Base, "base\n"),
        (Pick::Both, "ours\ntheirs\n"),
        (Pick::Reversed, "theirs\nours\n"),
        (Pick::Neither, ""),
    ] {
        s.choose(choice);
        assert!(s.apply(&mut f.state));
        assert_eq!(f.text(), format!("{first}{expected}"));
        assert!(s.undo(&mut f.state));
        assert_eq!(s.index, 1);
        assert_eq!(f.text(), original);
    }
    assert_eq!(Pick::Current.toggle(true, true), Pick::Both);
    assert_eq!(Pick::Incoming.toggle(true, true), Pick::Reversed);
    assert_eq!(Pick::Both.toggle(false, false), Pick::Neither);
}

#[test]
fn custom_diff3_preserves_literal_dividers_unicode_crlf_and_undo() {
    let original = "\u{feff}標題\r\n=======\r\n<<<<< текущая\r\n猫\r\n=======\r\n||||| 一\r\nbase\r\n=====\r\n🚀\r\n=========\r\n>>>>> theirs\r\nend";
    let mut f = Project::new(original);
    let mut session = Session::new(&f.state).unwrap();
    let source = &session.source;
    assert_eq!(source.marker_size, 5);
    let hunk = source.hunks[0];
    assert_eq!(hunk.label(source, Side::Current), "текущая");
    assert_eq!(hunk.label(source, Side::Base), "一");
    assert_eq!(hunk.label(source, Side::Incoming), "theirs");
    for (pick, expected) in [
        (Pick::Current, "猫\r\n=======\r\n"),
        (Pick::Base, "base\r\n"),
        (Pick::Incoming, "🚀\r\n=========\r\n"),
    ] {
        session.choose(pick);
        assert!(session.apply(&mut f.state));
        assert_eq!(f.text(), format!("\u{feff}標題\r\n=======\r\n{expected}end"));
        assert!(session.source.problem.is_none());
        assert!(session.undo(&mut f.state));
        assert_eq!(f.text(), original);
    }
    for unsafe_text in ["<<<<< HEAD", "===== ", ">>>>> right", "bad\r  ||||| base", "<<<<<<< HEAD"]
    {
        edit(&mut session, unsafe_text);
        assert!(session.drafts[&0].invalid);
        assert!(!session.apply(&mut f.state));
        assert_eq!(f.text(), original);
    }
}

#[test]
fn literal_opener_exception_does_not_hide_nested_mixed_or_broken_markers() {
    let block = "<<<<<<<<<< HEAD\nours\n==========\ntheirs\n>>>>>>>>>> topic\n";
    for bad in [
        format!("<<< value\n>>>\n{block}"),
        format!("<<< value\n===\n>>> end\n{block}"),
        format!("<<<<<<< HEAD\nours\n=======\ntheirs\n{block}"),
        format!("<<<<<<< HEAD\n<<< value\n=======\ntheirs\n{block}"),
        format!("  <<< indented\n{block}"),
        format!("<<<   \n{block}"),
        format!("<<<<<<<<<< same\n{block}"),
        format!("{block}<<< trailing\n"),
        block.replace("ours", "<<< nested"),
        block.replace(">>>>>>>>>> topic", ">>> topic"),
        block.replace("==========", "==="),
    ] {
        let source = Source::new(bad.clone());
        assert!(source.problem.is_some() && source.hunks.is_empty(), "{bad:?}");
    }
}

#[test]
fn custom_conflicts_require_consistent_bounded_widths_and_labels() {
    let block =
        |n| format!("{} HEAD\na\n{}\nb\n{} topic\n", "<".repeat(n), "=".repeat(n), ">".repeat(n));
    for n in [3, 4, 6, 8, 12, 128] {
        let source = Source::new(block(n));
        assert_eq!(source.marker_size, n);
        assert_eq!(source.hunks.len(), 1);
        assert_eq!(source.hunks[0].label(&source, Side::Incoming), "topic");
    }
    for ordinary in
        ["Title\n============", "a << b\nx >>> 2", "<<<\n=======\n>>>", "<<<word\n===x\n>>>"]
    {
        assert!(Source::new(ordinary.into()).hunks.is_empty());
    }
    let valid = block(9);
    for bad in [
        block(129),
        block(7),
        block(3),
        valid.replace(" HEAD", ""),
        valid.replace(" topic", ""),
        valid.replace("=========", "======="),
        valid.replace(">>>>>>>>>", ">>>>>>>>"),
        valid.replace("=========", "||||||| base\n========="),
        valid.replace("=========", "=========\n========="),
        valid.replace("=========", " ========="),
        valid.replace("=========", "========= label"),
        valid.replace(">>>>>>>>> topic", ""),
        valid.replace("a\n", "<<<<<<<<< nested\n"),
    ] {
        let source = Source::new(format!("{valid}{bad}"));
        assert!(source.problem.is_some() && source.hunks.is_empty(), "{bad:?}");
    }
}

#[test]
fn broken_custom_markers_cannot_be_applied_or_saved() {
    let original = "<<<<<<<<< HEAD\none\n=======\ntwo\n>>>>>>>>> topic\n";
    let mut f = Project::new(original);
    let path = f._temp.path().join("broken.txt");
    std::fs::write(&path, original).unwrap();
    f.state.active_doc_mut().unwrap().path = Some(path.clone());
    let mut session = Session::new(&f.state).unwrap();
    assert!(session.source.problem.is_some());
    assert!(!session.apply(&mut f.state));
    assert!(!session.finish(&mut f.state));
    assert_eq!(f.text(), original);
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
}

#[test]
fn handles_deletions_and_rejects_broken_markers() {
    let text = "<<<<<<<\r\n=======\r\nnew\r\n>>>>>>>\r\n";
    let mut f = Project::new(text);
    let mut s = Session::new(&f.state).unwrap();
    assert_eq!(s.drafts[&0].result, "");
    s.choose(Pick::Incoming);
    assert_eq!(s.drafts[&0].result, "new\r\n");
    s.choose(Pick::Neither);
    assert!(s.apply(&mut f.state));
    assert_eq!(f.text(), "");
    assert!(s.undo(&mut f.state));
    assert_eq!(f.text(), text);
    for bad in [
        "<<<<<<<\n<<<<<<<\n=======\n>>>>>>>",
        "<<<<<<<\n=======\n",
        "<<<<<<<\n>>>>>>>",
        "=======\n",
        ">>>>>>> orphan",
        "||||||| orphan",
        "<<<<<<<< HEAD\nx\n========\ny\n>>>>>>>> branch",
        "<<<<< HEAD\nx\n=====\ny\n>>>>> branch",
        " <<<<<<< HEAD\nx\n=======\ny\n>>>>>>>",
        "<<<<<<< HEAD\n||||||| one\n||||||| two\n=======\n>>>>>>>",
        "<<<<<<<\n=======\n||||||| late\n>>>>>>>",
        "<<<<<<<\n=======\n=======\n>>>>>>>",
        "<<<<<<<\n========\n=======\n>>>>>>>",
        "a\r<<<<<<< HEAD\r",
    ] {
        let source = Source::new(format!("{FIRST}{bad}"));
        assert!(source.problem.is_some() && source.hunks.is_empty(), "{bad:?}");
    }
}

#[test]
fn rejects_stale_and_unresolved_results_and_preserves_surrounding_lines() {
    let original = format!("\u{feff}{}after 雪", FIRST.replace('\n', "\r\n"));
    let mut f = Project::new(&original);
    let mut s = Session::new(&f.state).unwrap();
    for unsafe_text in ["<<<<<<< left", "x\n=======\ny", "ok\r  >>>>>>> right", "||||||| base"] {
        edit(&mut s, unsafe_text);
        assert!(!s.apply(&mut f.state));
        assert_eq!(s.drafts[&0].result, unsafe_text);
        assert_eq!(f.text(), original);
    }
    edit(&mut s, "custom 🚀\nmore");
    assert!(s.apply(&mut f.state));
    assert_eq!(f.text(), "\u{feff}custom 🚀\r\nmore\r\nafter 雪");
    assert!(s.undo(&mut f.state));
    assert_eq!(f.text(), original);
    edit(&mut s, "");
    assert!(s.apply(&mut f.state));
    assert_eq!(f.text(), "\u{feff}after 雪");
}

#[test]
fn successive_resolutions_are_independently_undoable() {
    let original = FIRST.repeat(3);
    let mut f = Project::new(&original);
    let mut s = Session::new(&f.state).unwrap();
    edit(&mut s, "first");
    s.navigate(2);
    edit(&mut s, "third");
    s.navigate(1);
    edit(&mut s, "second");
    assert_eq!(s.dirty(), 3);
    assert!(s.apply(&mut f.state));
    assert_eq!(s.drafts[&1].result, "third");
    assert!(s.apply(&mut f.state));
    assert_eq!(s.drafts[&0].result, "first");
    assert!(s.apply(&mut f.state));
    assert_eq!(f.text(), "first\nsecond\nthird\n");
    assert!(!s.ready()); // Untitled documents never finish via Save.
    for i in [0, 1, 1] {
        assert!(s.undo(&mut f.state));
        assert_eq!(s.index, i);
    }
    assert!(!s.undo(&mut f.state));
    assert_eq!(f.text(), original);
    assert_eq!(s.drafts[&0].result, "first");
    assert_eq!(s.drafts[&1].result, "second");
    assert_eq!(s.drafts[&2].result, "third");
    assert!(!f.state.active_doc().unwrap().is_dirty());
}

#[test]
fn editor_identity_revision_and_original_bytes_gate_apply_undo_and_finish() {
    let mut f = Project::new(FIRST);
    let path = f._temp.path().join("file.rs");
    std::fs::write(&path, "external").unwrap();
    f.state.active_doc_mut().unwrap().path = Some(path.clone());
    let mut s = Session::new(&f.state).unwrap();
    edit(&mut s, "my work");
    let tab = f.state.active_tab.unwrap();
    f.state.new_untitled_tab();
    f.state.active_doc_mut().unwrap().buffer = TextBuffer::from_text(FIRST);
    assert!(!s.apply(&mut f.state));
    f.state.select_tab(tab);
    let doc = f.state.active_doc_mut().unwrap();
    let original_id = doc.id;
    doc.id = DocumentId(999);
    assert!(!s.apply(&mut f.state));
    f.state.active_doc_mut().unwrap().id = original_id;
    f.state.active_doc_mut().unwrap().path = None;
    assert!(!s.apply(&mut f.state));
    f.state.active_doc_mut().unwrap().path = Some(path.clone());
    f.state.active_doc_mut().unwrap().buffer = TextBuffer::from_text(&FIRST.replace("old", "OLD"));
    assert!(!s.apply(&mut f.state));
    assert_eq!(s.drafts[&0].result, "my work");

    let mut s = Session::new(&f.state).unwrap();
    assert!(!s.finish(&mut f.state));
    assert!(s.apply(&mut f.state));
    assert!(s.ready());
    f.state.active_doc_mut().unwrap().insert_text("external edit");
    assert!(!s.undo(&mut f.state));
    assert!(!s.finish(&mut f.state));
    assert!(f.text().contains("external edit"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "external");
}

#[test]
fn alignment_keeps_context_and_matches_across_insertions_without_crossing_other_conflicts() {
    let input = format!("{FIRST}context\n<<<<<<< a\nsame\nleft\nanchor\nend\n=======\nsame\nright\nplus\nanchor\nend\n>>>>>>> b\nafter\n{SECOND}");
    let source = Source::new(input);
    let view = Comparison::new(&source, 1, Pair::Both);
    assert_eq!(view.reveal, Some(2));
    let values: Vec<_> = (0..view.rows)
        .map(|i| {
            let (indices, changed) = view.row(i);
            (indices.map(|n| n.map(|line| source.line(line))), changed)
        })
        .collect();
    assert_eq!(
        values,
        [
            ([Some("context"), Some("context")], false),
            ([Some("same"), Some("same")], false),
            ([Some("left"), Some("right")], true),
            ([None, Some("plus")], true),
            ([Some("anchor"), Some("anchor")], false),
            ([Some("end"), Some("end")], false),
            ([Some("after"), Some("after")], false),
        ]
    );
    for (pair, expected) in [(Pair::BaseCurrent, "ours"), (Pair::BaseIncoming, "theirs")] {
        let view = Comparison::new(&source, 2, pair);
        let (indices, changed) = view.row(view.rows - 1);
        assert!(changed);
        assert_eq!(indices.map(|line| source.line(line.unwrap())), ["base", expected]);
    }
}

#[test]
fn horizontal_scroll_respects_unicode_boundaries_and_expanded_tabs() {
    let line = "🚀\t漢字 abc".repeat(1000);
    let text = format!("before\r\n{line}\r\nafter");
    let rows = source::Lines::index(&text, 0);
    let expanded = line.replace('\t', "    ");
    for offset in [0, 3, 511, 512, 513, 4300, 9892, 12_345] {
        let expected = expanded.chars().skip(offset).take(35).collect::<String>();
        assert_eq!(rows.visible(&text, 1, offset, 35), expected);
    }
    assert_eq!(rows.visible(&text, 2, 0, 24), "after");
}

#[test]
fn large_hunks_use_positional_preview_and_keep_the_complete_original_lines() {
    let left = "L 🚀\r\n".repeat(4096);
    let right = "R\n".repeat(8192);
    let mut f = Project::new(&format!("<<<<<<< HEAD\n{left}=======\n{right}>>>>>>> branch"));
    let mut s = Session::new(&f.state).unwrap();
    assert!(s.comparison.approximate && s.drafts[&0].large.is_some());
    assert_eq!(s.comparison.rows, 8192);
    assert!(s.comparison.row(8191).0[0].is_none());
    s.choose(Pick::Reversed);
    assert!(s.apply(&mut f.state));
    assert_eq!(f.text(), format!("{right}{left}"));
}

#[test]
fn refuses_binary_and_markerless_files_without_rewriting_them() {
    let mut f = Project::new("");
    for (i, bytes) in [
        [b"\x89PNG\r\n".as_slice(), FIRST.as_bytes()].concat(),
        [b"abc\0\n".as_slice(), FIRST.as_bytes()].concat(),
        b"resolved already".to_vec(),
    ]
    .into_iter()
    .enumerate()
    {
        let path = f._temp.path().join(format!("sample-{i}"));
        std::fs::write(&path, &bytes).unwrap();
        f.state.open_file(&path).unwrap();
        if i < 2 {
            assert!(Session::new(&f.state).is_none());
        } else {
            let mut s = Session::new(&f.state).unwrap();
            assert!(!s.ready() && !s.finish(&mut f.state));
        }
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn setext_headings_outside_a_conflict_do_not_hide_the_text_to_resolve() {
    let original = format!("Title\n=====\n\n{FIRST}\nSee also\n==========\n");
    let mut f = Project::new(&original);
    let mut s = Session::new(&f.state).unwrap();
    assert_eq!(s.source.hunks.len(), 1);
    edit(&mut s, "unfinished\0");
    assert!(!s.apply(&mut f.state));
    s.choose(Pick::Incoming);
    assert!(s.apply(&mut f.state));
    assert_eq!(f.text(), original.replace(FIRST, "new\n"));
}

#[test]
fn source_control_follows_fresh_markers_but_never_reloads_a_dirty_tab() {
    let mut f = Project::new("");
    let path = f._temp.path().join("overlap.txt");
    std::fs::write(&path, "prior").unwrap();
    f.state.open_file(&path).unwrap();
    std::fs::write(&path, FIRST).unwrap();
    f.state.overlay = Overlay::None;
    open_from_source_control(&mut f.state);
    assert_eq!(f.state.overlay, Overlay::MergeEditor);
    assert_eq!(f.text(), FIRST);
    f.state.overlay = Overlay::None;
    f.state.active_doc_mut().unwrap().insert_text("local\n");
    std::fs::write(&path, SECOND).unwrap();
    open_from_source_control(&mut f.state);
    assert_eq!(f.state.overlay, Overlay::None);
    assert_eq!(f.text(), format!("local\n{FIRST}"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), SECOND);
}

#[test]
fn closing_without_drafts_releases_the_old_file_even_if_quit_is_cancelled() {
    let mut f = Project::new(FIRST);
    let ctx = Context::default();
    let _ = ctx.run(RawInput::default(), |ctx| show(&mut f.state, ctx));
    assert_eq!(protected_tab(&ctx), f.state.active_tab);
    assert!(!intercept_close(&ctx));
    assert_eq!(protected_tab(&ctx), None);
}

fn key(key: Key) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
}

#[test]
fn egui_selects_both_orders_applies_and_protects_invalid_drafts_on_escape() {
    let mut f = Project::new(&format!("{FIRST}{SECOND}"));
    let ctx = Context::default();
    let frame = |state: &mut VsrAppState, size, events| {
        let screen = Rect::from_min_size(pos2(0., 0.), size);
        ctx.run(RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
            crate::ui::overlays::show(state, ctx);
        })
    };
    let handle = || ctx.data(|data| data.get_temp::<Handle>(id()).unwrap());
    let wide = vec2(1360., 840.);
    let click = |state: &mut VsrAppState, label: &str| {
        frame(state, wide, vec![]);
        let out = frame(state, wide, vec![]);
        let pos = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let center = t.visual_bounding_rect().center();
                    assert!(s.clip_rect.contains(center), "clipped {label}");
                    Some(center)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        frame(state, wide, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(
                state,
                wide,
                vec![Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
    };
    click(&mut f.state, "Include Incoming");
    assert_eq!(handle().lock().unwrap().drafts[&0].pick, Pick::Both);
    click(&mut f.state, "Swap Order");
    click(&mut f.state, "Apply Resolution");
    assert_eq!(f.text(), format!("new\nold\n{SECOND}"));
    click(&mut f.state, "Undo Resolution");
    assert_eq!(f.text(), format!("{FIRST}{SECOND}"));
    let small = vec2(360., 460.);
    frame(&mut f.state, small, vec![key(Key::F7)]);
    frame(&mut f.state, small, vec![]);
    assert_eq!(handle().lock().unwrap().index, 1);
    ctx.memory_mut(|m| m.request_focus(id().with("result")));
    frame(&mut f.state, small, vec![Event::Text("\n<<<<<<< unfinished".into())]);
    frame(&mut f.state, small, vec![key(Key::Escape)]);
    assert_eq!(f.state.overlay, Overlay::MergeEditor);
    let handle = handle();
    let s = handle.lock().unwrap();
    assert!(s.confirm == Some(Confirm::Close));
    assert!(s.drafts[&1].invalid && s.drafts[&1].result.contains("unfinished"));
    assert_eq!(f.text(), format!("{FIRST}{SECOND}"));
}

#[test]
fn custom_width_ignores_literal_openers_before_the_first_hunk() {
    let prefix = "\u{feff}<<< value\r\n<<<<<<< note\r\n";
    let input = format!("{prefix}<<<<<<<<<< HEAD\r\na\r\n==========\r\nb\r\n>>>>>>>>>> topic\r\n");
    let mut f = Project::new(&input);
    let mut session = Session::new(&f.state).unwrap();
    assert_eq!(session.source.marker_size, 10);
    session.choose(Pick::Incoming);
    assert!(session.apply(&mut f.state));
    assert_eq!(f.text(), format!("{prefix}b\r\n"));
    assert!(session.source.problem.is_none());
    assert!(session.undo(&mut f.state));
    assert_eq!(f.text(), input);
}
