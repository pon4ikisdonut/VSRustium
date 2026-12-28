use super::*;

fn notebook(source: Value) -> Notebook {
    let mut notebook = Notebook::new(json!([]));
    let book = json!({"nbformat":4,"nbformat_minor":5,"cells":[
        {"cell_type":"markdown","id":"title","source":source,
         "metadata":{"keep":true},"attachments":{"plot":{"image/png":"untrusted"}}},
        {"cell_type":"code","id":"code","source":"print(1)","outputs":[]},
        {"cell_type":"raw","id":"raw","source":"# literal"}
    ]});
    notebook.state.active_doc_mut().unwrap().replace_all_text(&book.to_string());
    notebook
}

#[test]
fn preview_shares_the_draft_and_apply_is_one_document_edit() {
    let mut notebook = notebook(json!([]));
    let original = notebook.state.active_doc().unwrap().buffer.text();
    let text = "# Orbit Ω\n- **one**";
    notebook.click("Source");
    notebook.frame(vec![Event::Paste(text.into())]);
    notebook.click("Preview");
    let frame = notebook.frame(vec![Event::Text("ignored".into())]);
    assert!(label(&frame, "Orbit Ω\n•  one\n").is_some());
    assert!(label(&frame, "Run Cell").is_none());
    notebook.click("Cells");
    notebook.click("Next");
    let draft = notebook.draft();
    assert!(draft.markdown_preview && draft.menu.is_none() && draft.exec.kernel.is_none());
    assert_eq!(draft.index, 0);
    assert_eq!(draft.edited.as_deref(), Some(text));
    notebook.click("Source");
    assert_eq!(notebook.draft().edited.as_deref(), Some(text));
    assert_eq!(notebook.state.active_doc().unwrap().buffer.text(), original);
    notebook.click("Preview");
    notebook.click("Apply Cell");
    notebook.frame(vec![]);
    let applied = notebook.state.active_doc().unwrap().buffer.text();
    let mut expected = parse(&original).unwrap();
    expected["cells"][0]["source"] = json!(["# Orbit Ω\n", "- **one**"]);
    assert_eq!(parse(&applied).unwrap(), expected);
    assert!(notebook.draft().markdown_preview);
    notebook.click("Close");
    let doc = notebook.state.active_doc_mut().unwrap();
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), original);
    assert!(doc.redo());
    assert_eq!(doc.buffer.text(), applied);
}

#[test]
fn narrow_table_keeps_controls_visible_and_revert_keeps_the_document() {
    let mut notebook = notebook(json!(""));
    notebook.screen = egui::vec2(300., 300.);
    let original = notebook.state.active_doc().unwrap().buffer.text();
    notebook.click("Source");
    notebook.frame(vec![Event::Paste(
        "A|B|C|D|E|F|G|H\n---|---|---|---|---|---|---|---\n**OK**|2|3|4|5|6|7|8".into(),
    )]);
    notebook.click("Preview");
    notebook.frame(vec![]);
    let frame = notebook.frame(vec![]);
    for text in ["A", "OK", "Source", "Preview", "Apply Cell", "Revert Cell", "Close"] {
        let pos = label(&frame, text).unwrap_or_else(|| panic!("missing {text}"));
        assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, notebook.screen).contains(pos));
    }
    notebook.click("Revert Cell");
    let frame = notebook.frame(vec![]);
    assert!(label(&frame, "Apply Cell").is_none());
    assert_eq!(notebook.draft().edited.as_deref(), Some(""));
    assert!(notebook.draft().markdown_preview);
    notebook.click("Cells");
    notebook.click("Add Markdown");
    notebook.frame(vec![]);
    assert_eq!(notebook.draft().index, 1);
    assert!(!notebook.draft().markdown_preview);
    notebook.click("Close");
    let doc = notebook.state.active_doc_mut().unwrap();
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), original);
}

#[test]
fn links_images_and_html_stay_inert_and_the_view_is_cell_local() {
    let source = "[link](https://example.invalid/)\n![a](attachment:plot)\n![b](file:///x.png)\n<script>never()</script>";
    let mut notebook = notebook(json!(source));
    let mock = notebook.mock();
    notebook.click("Preview");
    notebook.frame(vec![]);
    let frame = notebook.frame(vec![]);
    let center = label(&frame, &format!("{source}\n")).unwrap();
    assert!(frame.shapes.iter().all(|s| s.shape.texture_id() == TextureId::default()));
    notebook.frame(vec![Event::PointerMoved(center)]);
    for pressed in [true, false] {
        let frame = notebook.frame(vec![Event::PointerButton {
            pos: center,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(frame.platform_output.commands.is_empty());
    }
    notebook.click("Next");
    let frame = notebook.frame(vec![]);
    assert!(label(&frame, "Preview").is_none());
    assert!(label(&frame, "Run Cell").is_some());
    notebook.click("Next");
    let frame = notebook.frame(vec![]);
    assert!(label(&frame, "Preview").is_none());
    assert!(label(&frame, "Run Cell").is_none());
    notebook.click("Previous");
    notebook.click("Previous");
    notebook.frame(vec![]);
    let draft = notebook.draft();
    assert!(!draft.markdown_preview && draft.exec.kernel.is_some());
    assert_eq!(draft.edited.as_deref(), Some(source));
    assert!(mock.commands.try_recv().is_err());
}
