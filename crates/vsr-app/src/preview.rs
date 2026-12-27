//! Read-only Markdown preview. Raw HTML, images and links never initiate requests.
use crate::state::{Overlay, VsrAppState};
use egui::{text::LayoutJob, FontId, TextFormat, Visuals};

fn inline(job: &mut LayoutJob, mut line: &str, body: &TextFormat, visuals: &Visuals) {
    while let Some(index) = line.find(['*', '`']) {
        job.append(&line[..index], 0.0, body.clone());
        line = &line[index..];
        let marker = if line.starts_with("**") { "**" } else { &line[..1] };
        line = &line[marker.len()..];
        let Some(end) = line.find(marker) else {
            job.append(marker, 0.0, body.clone());
            continue;
        };
        let mut style = body.clone();
        match marker {
            "`" => {
                style.font_id = FontId::monospace(body.font_id.size);
                style.background = visuals.code_bg_color;
            }
            "**" => style.color = visuals.strong_text_color(),
            _ => style.italics = true,
        }
        job.append(&line[..end], 0.0, style);
        line = &line[end + marker.len()..];
    }
    job.append(line, 0.0, body.clone());
}

enum Block<'a> {
    Text(LayoutJob),
    Table(Vec<Vec<&'a str>>),
}

fn cells(line: &str) -> Option<Vec<&str>> {
    if !line.contains('|') {
        return None;
    }
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = line.strip_suffix('|').unwrap_or(line);
    let cells: Vec<_> = line.split('|').take(13).map(str::trim).collect();
    (cells.len() <= 12).then_some(cells)
}

fn render<'a>(source: &'a str, visuals: &Visuals) -> Vec<Block<'a>> {
    let mut blocks = Vec::new();
    let mut job = LayoutJob::default();
    let mut fence = None;
    let mut lines = source.lines().peekable();
    while let Some(raw) = lines.next() {
        let line = raw.trim_start();
        if let Some(marker) = fence {
            if line.trim_end() == marker {
                fence = None;
            } else {
                let mut code = TextFormat::simple(FontId::monospace(14.0), visuals.text_color());
                code.background = visuals.code_bg_color;
                job.append(raw, 0.0, code.clone());
                job.append("\n", 0.0, code);
            }
            continue;
        }
        if line.starts_with("```") || line.starts_with("~~~") {
            fence = Some(&line[..3]);
            continue;
        }
        if let Some(header) = cells(line) {
            if lines.peek().and_then(|next| cells(next)).is_some_and(|markers| {
                markers.len() == header.len()
                    && markers.iter().all(|m| {
                        let dashes = m.trim_matches(':');
                        dashes.len() >= 3 && dashes.bytes().all(|b| b == b'-')
                    })
            }) {
                if !job.text.is_empty() {
                    blocks.push(Block::Text(std::mem::take(&mut job)));
                }
                lines.next();
                let mut rows = vec![header];
                while let Some(row) =
                    lines.peek().and_then(|next| cells(next)).filter(|r| r.len() == rows[0].len())
                {
                    rows.push(row);
                    lines.next();
                }
                blocks.push(Block::Table(rows));
                continue;
            }
        }
        let mut style = TextFormat::simple(FontId::proportional(15.0), visuals.text_color());
        let depth = line.bytes().take_while(|&b| b == b'#').count();
        let text = if (1..=6).contains(&depth) && line[depth..].starts_with(' ') {
            style.font_id.size = [30., 25., 21., 19., 17., 16.][depth - 1];
            style.color = visuals.strong_text_color();
            &line[depth + 1..]
        } else if let Some(quote) = line.strip_prefix("> ") {
            style.italics = true;
            style.color = visuals.weak_text_color();
            job.append("│  ", 0.0, style.clone());
            quote
        } else if let Some(item) = ["- ", "* ", "+ "].iter().find_map(|m| line.strip_prefix(m)) {
            let (bullet, item) = match item.get(..4) {
                Some("[ ] ") => ("[ ]  ", &item[4..]),
                Some("[x] " | "[X] ") => ("[x]  ", &item[4..]),
                _ => ("•  ", item),
            };
            job.append(bullet, 12.0, style.clone());
            item
        } else {
            line
        };
        inline(&mut job, text, &style, visuals);
        job.append("\n", 0.0, style);
    }
    if !job.text.is_empty() {
        blocks.push(Block::Text(job));
    }
    blocks
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &egui::Context) {
    let dialog = egui::Modal::new(egui::Id::new("markdown-preview")).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 90.).clamp(170., 820.));
        ui.heading("Markdown Preview");
        ui.separator();
        if let Some(doc) = state.active_doc() {
            if doc.buffer.len_bytes() <= 128 * 1024 {
                egui::ScrollArea::vertical()
                    .id_salt(state.active_tab)
                    .max_height((ctx.screen_rect().height() - 160.).max(80.))
                    .show(ui, |ui| {
                        for (i, block) in
                            render(&doc.buffer.text(), ui.visuals()).into_iter().enumerate()
                        {
                            match block {
                                Block::Text(job) => {
                                    ui.label(job);
                                }
                                Block::Table(rows) => {
                                    let width = (ui.available_width() / rows[0].len() as f32 - 10.)
                                        .max(40.);
                                    egui::Grid::new(("markdown-table", i))
                                        .striped(true)
                                        .max_col_width(width)
                                        .show(ui, |ui| {
                                            for (r, row) in rows.iter().enumerate() {
                                                for cell in row {
                                                    let color = if r == 0 {
                                                        ui.visuals().strong_text_color()
                                                    } else {
                                                        ui.visuals().text_color()
                                                    };
                                                    let style = TextFormat::simple(
                                                        FontId::proportional(15.),
                                                        color,
                                                    );
                                                    let mut job = LayoutJob::default();
                                                    inline(&mut job, cell, &style, ui.visuals());
                                                    ui.label(job);
                                                }
                                                ui.end_row();
                                            }
                                        });
                                }
                            }
                        }
                    });
            } else {
                ui.label("Preview supports documents up to 128 KiB.");
            }
        } else {
            ui.label("Open a Markdown document first.");
        }
        ui.button("Close").clicked()
    });
    if dialog.inner || dialog.should_close() {
        state.overlay = Overlay::None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_preserve_surrounding_text_and_fenced_code() {
        let blocks = render(
            "Hi\n| A | B |\n| :--- | ---: |\n猫 | **OK**\n~~~\nA|B\n---|---\n~~~",
            &Visuals::dark(),
        );
        let [Block::Text(before), Block::Table(rows), Block::Text(after)] = blocks.as_slice()
        else {
            panic!()
        };
        assert_eq!(before.text, "Hi\n");
        assert_eq!(rows, &[["A", "B"], ["猫", "**OK**"]]);
        assert_eq!(after.text, "A|B\n---|---\n");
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
        let Block::Text(job) =
            render("~~~rust\n  # **abc**\n~~~\n#tag\n*unfinished", &Visuals::light()).remove(0)
        else {
            panic!()
        };
        assert_eq!(job.text, "  # **abc**\n#tag\n*unfinished\n");
    }
}
