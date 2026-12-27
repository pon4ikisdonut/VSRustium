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

fn render(source: &str, visuals: &Visuals) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut fence = None;
    for raw in source.lines() {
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
    job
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
                        ui.label(render(&doc.buffer.text(), ui.visuals()));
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
    fn headings_lists_and_inline_text() {
        let job = render("# Привіт\r\n- **Hello** *world* `a*b`\n> Ω", &Visuals::dark());
        assert_eq!(job.text, "Привіт\n•  Hello world a*b\n│  Ω\n");
        assert_eq!(job.sections[0].format.font_id.size, 30.);
        assert!(job.sections.iter().any(|s| s.format.italics));
    }

    #[test]
    fn code_preserves_indentation_and_markers() {
        let job = render("~~~rust\n  # **abc**\n~~~\n#tag\n*unfinished", &Visuals::light());
        assert_eq!(job.text, "  # **abc**\n#tag\n*unfinished\n");
    }
}
