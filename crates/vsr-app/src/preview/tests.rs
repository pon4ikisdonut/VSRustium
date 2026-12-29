use super::*;

#[test]
fn tables_preserve_surrounding_text_and_fenced_code() {
    let blocks = render(
        "Hi\n| A | B |\n| :--- | ---: |\n猫 | **OK**\n~~~\nA|B\n---|---\n~~~",
        &Visuals::dark(),
    );
    let [Block::Text(before), Block::Table(rows), Block::Code(after)] = blocks.as_slice() else {
        panic!()
    };
    assert_eq!(before.text, "Hi\n");
    assert_eq!(rows, &[["A", "B"], ["猫", "**OK**"]]);
    assert_eq!(after, "A|B\n---|---\n");
}

#[test]
fn headings_lists_and_inline_text() {
    let Block::Text(job) =
        render("# Привіт\r\n- **Hello** *world* `a*b`\n> Ω", &Visuals::dark()).remove(0)
    else {
        panic!()
    };
    assert_eq!(job.text, "Привіт\n•  Hello world a*b\n│  Ω\n");
    assert_eq!(job.sections[0].format.font_id.size, 30.);
    assert!(job.sections.iter().any(|s| s.format.italics));
}

#[test]
fn code_preserves_indentation_and_markers() {
    let blocks = render("~~~rust\n  # **abc**\n~~~\n#tag\n*unfinished", &Visuals::light());
    let [Block::Code(code), Block::Text(after)] = blocks.as_slice() else { panic!() };
    assert_eq!(code, "  # **abc**\n");
    assert_eq!(after.text, "#tag\n*unfinished\n");
}

fn text(source: &str) -> LayoutJob {
    let mut blocks = render(source, &Visuals::dark());
    assert_eq!(blocks.len(), 1);
    let Block::Text(job) = blocks.remove(0) else { panic!("unexpected table") };
    job
}

fn monospace(job: &LayoutJob) -> Vec<&str> {
    job.sections
        .iter()
        .filter(|section| section.format.font_id.family == egui::FontFamily::Monospace)
        .map(|section| &job.text[section.byte_range.clone()])
        .collect()
}

#[test]
fn fences_preserve_shorter_runs_other_markers_and_trailing_text() {
    let blocks = render(
        concat!(
            "  ````rust\r\n    α\r\n ```\r\n  ~~~~~\r\n  ```` trailing\r\n",
            "    ````\r\n  - [x] **code**\r\n  `````  \r\n# Done\r\n",
            "~~~~lang`\n~~~\n````\n~~~~~\n**OK**"
        ),
        &Visuals::dark(),
    );
    let [Block::Code(first), Block::Text(done), Block::Code(second), Block::Text(after)] =
        blocks.as_slice()
    else {
        panic!()
    };
    assert_eq!(first, "  α\n```\n~~~~~\n```` trailing\n  ````\n- [x] **code**\n");
    assert_eq!(done.text, "Done\n");
    assert!(monospace(done).is_empty());
    assert_eq!(second, "~~~\n````\n");
    assert_eq!(after.text, "OK\n");
    let blocks = render("````\n```\n# literal", &Visuals::dark());
    let [Block::Code(code)] = blocks.as_slice() else { panic!() };
    assert_eq!(code, "```\n# literal\n");
    assert_eq!(text("    ```\n# Real").text, "```\nReal\n");
    assert_eq!(text("```not a fence```\n# Real").text, "not a fence\nReal\n");
}

#[test]
fn inline_code_uses_equal_runs_and_preserves_literal_inner_markup() {
    let job = text("猫 `` `a*b` ``, `**x**`, ``a```b``, ` c  `, `   `.");
    assert_eq!(job.text, "猫 `a*b`, **x**, a```b, c ,    .\n");
    assert_eq!(monospace(&job), ["`a*b`", "**x**", "a```b", "c ", "   "]);
    let job = text("Ω ``no `ok` ``` unmatched");
    assert_eq!(job.text, "Ω ``no ok ``` unmatched\n");
    assert_eq!(monospace(&job), ["ok"]);
    let job = text(r"escaped \` followed by `code\`");
    assert_eq!(job.text, "escaped ` followed by code\\\n");
    assert_eq!(monospace(&job), [r"code\"]);
    let mut many = String::new();
    for width in 1..500 {
        many.push('x');
        many.push_str(&"`".repeat(width));
    }
    assert_eq!(text(&many).text, format!("{many}\n"));
}

#[test]
fn escaped_pipes_are_content_even_inside_code_and_at_table_edges() {
    let blocks = render(
        "| A\\|B | Ω |\n| --- | :---: |\n``a\\|`b`` | **c\\|d**\n\\| | last\\|\n```a|b\nx|y\n```",
        &Visuals::dark(),
    );
    let [Block::Table(rows), Block::Code(code)] = blocks.as_slice() else { panic!() };
    assert_eq!(rows, &[["A|B", "Ω"], ["``a|`b``", "**c|d**"], ["|", "last|"]]);
    assert_eq!(code, "x|y\n");
    assert_eq!(monospace(&text(&rows[1][0])), ["a|`b"]);
    assert!(cells(r"plain\|text").is_none());
    assert!(cells("|").is_none());
    assert_eq!(cells(r"a\\|b").unwrap().len(), 2);
    assert_eq!(cells(&"x|".repeat(12)).unwrap().len(), 12);
    assert!(cells(&"x|".repeat(13)).is_none());
}

#[test]
fn task_markers_require_a_list_and_whitespace_before_the_label() {
    let job = text("-   [X]\t猫\n  *\t[ ]   Ω\n+ [x] **done**\n1. [ ] next\n2) [x] yes");
    assert_eq!(job.text, "[x]  猫\n[ ]  Ω\n[x]  done\n1. [ ]  next\n2) [x]  yes\n");
    assert_eq!(monospace(&job), ["[x]", "[ ]", "[x]", "[ ]", "[x]"]);
    let job = text("[x] prose\n- [x](file:///x)\n- [ ]猫\n+ [y] test\n1.[X] no\n- 猫");
    assert_eq!(job.text, "[x] prose\n•  [x](file:///x)\n•  [ ]猫\n•  [y] test\n1.[X] no\n•  猫\n");
    assert!(monospace(&job).is_empty());
}

#[test]
fn narrow_read_only_preview_keeps_markup_inert_and_limits_large_sources() {
    let ctx = egui::Context::default();
    let frame = |source: &str| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(210., 320.))),
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                body(ui, source);
                ui.label("After preview");
            });
        })
    };
    let source = concat!(
        r"- [x] ![x](file:///x.png)",
        "\n<script>never()</script>\n",
        "A|B|C|D|E|F\n---|---|---|---|---|---\n`a\\|b`|2|3|4|5|6"
    );
    frame(source);
    let rendered = frame(source);
    assert!(rendered.platform_output.commands.is_empty());
    assert!(rendered.shapes.iter().all(|s| s.shape.texture_id() == egui::TextureId::default()));
    let visible = |output: &egui::FullOutput, label: &str| {
        output.shapes.iter().any(|s| {
            let egui::Shape::Text(t) = &s.shape else { return false };
            t.galley.text().contains(label)
                && s.clip_rect.contains(t.visual_bounding_rect().center())
        })
    };
    for label in ["<script>never()", "file:///x.png", "a|b", "After preview"] {
        assert!(visible(&rendered, label), "{label}");
    }
    assert!(visible(&frame(&"x".repeat(128 * 1024 + 1)), "up to 128 KiB"));
}

#[test]
fn native_task_marks_padded_code_and_table_dividers_follow_the_theme() {
    for visuals in [Visuals::dark(), Visuals::light()] {
        let ctx = egui::Context::default();
        ctx.set_visuals(visuals.clone());
        let source = "- [x] checked\n- [ ] pending\n~~~\nHi\n  foo\n~~~\nA|B\n---|---\nΩ|yes";
        let frame = || {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(240., 420.))),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| body(ui, source));
            })
        };
        frame();
        let rendered = frame();
        let shapes = &rendered.shapes;
        let label = |value: &str| {
            shapes
                .iter()
                .find_map(|s| {
                    let egui::Shape::Text(t) = &s.shape else { return None };
                    (t.galley.text() == value).then(|| t.visual_bounding_rect())
                })
                .unwrap_or_else(|| panic!("missing {value}"))
        };
        let code = label("Hi\n  foo");
        assert!(shapes.iter().any(|s| {
            let egui::Shape::Rect(r) = &s.shape else { return false };
            r.fill == visuals.extreme_bg_color
                && r.rect.width() > 200.
                && r.rect.contains_rect(code.expand(4.))
        }));
        let tasks = label("[x]  checked\n[ ]  pending\n");
        let marks: Vec<_> = shapes
            .iter()
            .filter_map(|s| {
                let egui::Shape::Rect(r) = &s.shape else { return None };
                (r.rect.size() == vec2(15., 15.) && tasks.y_range().contains(r.rect.center().y))
                    .then_some(r)
            })
            .collect();
        assert_eq!(marks.len(), 2);
        assert_eq!(marks[0].fill, visuals.selection.bg_fill);
        assert!(marks[1].stroke.width > 0.);
        let header = label("A");
        let row = label("Ω");
        assert!(shapes.iter().any(|s| {
            let egui::Shape::LineSegment { points, .. } = &s.shape else { return false };
            points[0].y == points[1].y && points[0].y > header.bottom() && points[0].y < row.top()
        }));
        assert!(rendered.platform_output.commands.is_empty());
    }
}

#[test]
fn long_prose_and_task_lists_share_one_layout() {
    let source = "one ordinary line\n- [ ] a task\n".repeat(4_000);
    let blocks = render(&source, &Visuals::dark());
    let [Block::Text(job)] = blocks.as_slice() else { panic!() };
    assert_eq!(job.text.lines().count(), 8_000);
}
