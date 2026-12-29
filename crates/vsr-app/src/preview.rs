//! Read-only Markdown preview. Raw HTML, images and links never initiate requests.
use crate::state::{Overlay, VsrAppState};
use egui::{
    text::LayoutJob, vec2, Color32, FontId, Frame, Margin, Rect, Stroke, TextFormat, Ui, Visuals,
};
use std::borrow::Cow;

pub(crate) mod side;

fn escaped(line: &str, at: usize) -> bool {
    line[..at].bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

fn emphasis(job: &mut LayoutJob, line: &str, body: &TextFormat, visuals: &Visuals) {
    // Escaped backticks in prose are literal. Code itself bypasses this step.
    let unescaped;
    let mut line = if line.contains(r"\`") {
        unescaped = line.replace(r"\`", "`");
        &unescaped[..]
    } else {
        line
    };
    while let Some(index) = line.find('*') {
        job.append(&line[..index], 0.0, body.clone());
        line = &line[index..];
        let marker = if line.starts_with("**") { "**" } else { "*" };
        line = &line[marker.len()..];
        let Some(end) = line.find(marker) else {
            job.append(marker, 0.0, body.clone());
            continue;
        };
        let mut style = body.clone();
        if marker == "**" {
            style.color = visuals.strong_text_color();
        } else {
            style.italics = true;
        }
        job.append(&line[..end], 0.0, style);
        line = &line[end + marker.len()..];
    }
    if !line.is_empty() {
        job.append(line, 0.0, body.clone());
    }
}

fn inline(job: &mut LayoutJob, line: &str, body: &TextFormat, visuals: &Visuals) {
    // Match whole runs by length. Index from the right so unmatched runs
    // of many different lengths never rescan the rest of a long line.
    let mut next = Vec::new();
    let mut candidates = Vec::new();
    let mut end = line.len();
    while let Some(last) = line[..end].rfind('`') {
        let width = line[..=last].bytes().rev().take_while(|&b| b == b'`').count();
        let start = last + 1 - width;
        let skip = usize::from(escaped(line, start));
        if next.len() <= width {
            next.resize(width + 1, None);
        }
        if let Some(close) = next[width - skip] {
            candidates.push((start + skip, width - skip, close));
        }
        // Inside code, a backslash cannot escape the closing delimiter.
        next[width] = Some(start);
        end = start;
    }
    let mut from = 0;
    for (start, width, close) in candidates.into_iter().rev() {
        if start < from {
            continue;
        }
        emphasis(job, &line[from..start], body, visuals);
        let mut code = &line[start + width..close];
        if code.starts_with(' ') && code.ends_with(' ') && !code.trim_matches(' ').is_empty() {
            code = &code[1..code.len() - 1];
        }
        let mut style = body.clone();
        style.font_id = FontId::monospace(body.font_id.size);
        style.background = visuals.code_bg_color;
        job.append(code, 0.0, style);
        from = close + width;
    }
    emphasis(job, &line[from..], body, visuals);
}

struct Fence {
    marker: u8,
    width: usize,
    indent: usize,
}

impl Fence {
    fn run(raw: &str) -> Option<(Self, &str)> {
        let line = raw.trim_start_matches(' ');
        let indent = raw.len() - line.len();
        let marker = *line.as_bytes().first()?;
        if indent > 3 || !matches!(marker, b'`' | b'~') {
            return None;
        }
        let width = line.bytes().take_while(|&b| b == marker).count();
        (width >= 3).then_some((Self { marker, width, indent }, &line[width..]))
    }

    fn open(raw: &str) -> Option<Self> {
        let (run, info) = Self::run(raw)?;
        (run.marker != b'`' || !info.contains('`')).then_some(run)
    }

    fn closes(&self, raw: &str) -> bool {
        Self::run(raw).is_some_and(|(run, rest)| {
            run.marker == self.marker
                && run.width >= self.width
                && rest.trim_matches([' ', '\t']).is_empty()
        })
    }

    fn content<'a>(&self, raw: &'a str) -> &'a str {
        let skip = raw.bytes().take(self.indent).take_while(|&b| b == b' ').count();
        &raw[skip..]
    }
}

#[derive(Clone)]
enum Block<'a> {
    Text(LayoutJob),
    Code(String),
    Table(Vec<Vec<Cow<'a, str>>>),
}

fn cells(line: &str) -> Option<Vec<Cow<'_, str>>> {
    fn cell(value: &str) -> Cow<'_, str> {
        let value = value.trim();
        if value.contains(r"\|") {
            Cow::Owned(value.replace(r"\|", "|"))
        } else {
            Cow::Borrowed(value)
        }
    }

    if !line.contains('|') {
        return None;
    }
    let line = line.trim();
    let mut cells = Vec::new();
    let mut start = 0;
    for (index, _) in line.match_indices('|') {
        if escaped(line, index) {
            continue;
        }
        if index != 0 {
            if cells.len() == 12 {
                return None;
            }
            cells.push(cell(&line[start..index]));
        }
        start = index + 1;
    }
    if start == 0 {
        return None;
    }
    if start < line.len() {
        cells.push(cell(&line[start..]));
    }
    (1..=12).contains(&cells.len()).then_some(cells)
}

// Only render task markers after a list prefix. Bracketed prose and links
// outside a list remain literal, and a task never becomes an input widget.
fn list_item<'a>(
    job: &mut LayoutJob,
    line: &'a str,
    indent: usize,
    style: &TextFormat,
) -> Option<&'a str> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let marker = match line.as_bytes().get(digits) {
        Some(b'-' | b'+' | b'*') if digits == 0 => "•",
        Some(b'.' | b')') if (1..=9).contains(&digits) => &line[..=digits],
        _ => return None,
    };
    let rest = &line[digits + 1..];
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let item = rest.trim_start_matches([' ', '\t']);
    let task = match item.get(..3) {
        Some("[x]" | "[X]") => Some("[x]"),
        Some("[ ]" | "[\t]") => Some("[ ]"),
        _ => None,
    };
    let mut pad = 12.0 + indent.min(8) as f32 * 5.0;
    if let Some(task) = task.filter(|_| item[3..].starts_with([' ', '\t'])) {
        if digits != 0 {
            job.append(marker, pad, style.clone());
            job.append(" ", 0.0, style.clone());
            pad = 0.0;
        }
        let mut checkbox = style.clone();
        // Preserve the text for selection and accessibility. Paint a native
        // check mark over its reserved space after wrapping the paragraph.
        checkbox.font_id = FontId::monospace(12.);
        checkbox.line_height = Some(23.);
        checkbox.color = Color32::TRANSPARENT;
        job.append(task, pad, checkbox);
        job.append("  ", 0.0, style.clone());
        Some(item[3..].trim_start_matches([' ', '\t']))
    } else {
        job.append(marker, pad, style.clone());
        job.append("  ", 0.0, style.clone());
        Some(item)
    }
}

fn render<'a>(source: &'a str, visuals: &Visuals) -> Vec<Block<'a>> {
    let mut blocks = Vec::new();
    let mut job = LayoutJob::default();
    let mut lines = source.lines().peekable();
    while let Some(raw) = lines.next() {
        let line = raw.trim_start();
        if let Some(marker) = Fence::open(raw) {
            if !job.text.is_empty() {
                blocks.push(Block::Text(std::mem::take(&mut job)));
            }
            let mut code = String::new();
            for row in lines.by_ref() {
                if marker.closes(row) {
                    break;
                }
                code.push_str(marker.content(row));
                code.push('\n');
            }
            if !code.is_empty() {
                blocks.push(Block::Code(code));
            }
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
                while let Some(row) = lines
                    .peek()
                    .filter(|next| Fence::open(next).is_none())
                    .and_then(|next| cells(next))
                    .filter(|r| r.len() == rows[0].len())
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
        } else if let Some(item) = list_item(&mut job, line, raw.len() - line.len(), &style) {
            item
        } else {
            line
        };
        inline(&mut job, text, &style, visuals);
        // A blank line after a heading should not inherit the heading size.
        style.line_height = Some(8.);
        job.append("\n", 0.0, style);
    }
    if !job.text.is_empty() {
        blocks.push(Block::Text(job));
    }
    blocks
}

fn paragraph(ui: &mut Ui, mut job: LayoutJob) {
    if !job.sections.iter().any(|part| part.format.color == Color32::TRANSPARENT) {
        ui.add(egui::Label::new(job).wrap());
        return;
    }
    job.wrap.max_width = ui.available_width();
    let galley = ui.painter().layout_job(job);
    let response = ui.add(egui::Label::new(galley.clone()));
    let origin = response.rect.min;
    let painter = ui.painter();
    let visuals = ui.visuals();
    for row in &galley.rows {
        if !ui.is_rect_visible(row.rect.translate(origin.to_vec2())) {
            continue;
        }
        let Some(glyph) = row.glyphs.iter().find(|g| {
            g.chr == '['
                && galley.job.sections[g.section_index as usize].format.color
                    == Color32::TRANSPARENT
        }) else {
            continue;
        };
        let section = &galley.job.sections[glyph.section_index as usize];
        let checked = &galley.job.text[section.byte_range.clone()] == "[x]";
        let center = origin + vec2(glyph.pos.x + 10., row.rect.center().y);
        let rect = Rect::from_center_size(center, vec2(15., 15.));
        if checked {
            painter.rect_filled(rect, 3, visuals.selection.bg_fill);
            let stroke = Stroke::new(1.8_f32, visuals.selection.stroke.color);
            let joint = center + vec2(-1., 3.);
            painter.line_segment([center + vec2(-4., 0.), joint], stroke);
            painter.line_segment([joint, center + vec2(4., -3.)], stroke);
        } else {
            painter.rect_stroke(
                rect,
                3,
                Stroke::new(1.2_f32, visuals.weak_text_color()),
                egui::StrokeKind::Inside,
            );
        }
    }
}

fn code_block(ui: &mut Ui, mut code: String) {
    // Drop the synthetic final newline, retaining actual blank lines.
    code.pop();
    Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(4)
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(egui::Label::new(egui::RichText::new(code).monospace().size(14.)).wrap());
        });
}

fn table(ui: &mut Ui, index: usize, rows: Vec<Vec<Cow<'_, str>>>) {
    let count = rows[0].len();
    let gap = vec2(18., 9.);
    let width = ((ui.available_width() - 24. + gap.x) / count as f32 - gap.x).floor().max(64.);
    let total = (width + gap.x) * count as f32 - gap.x;
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    // Keep wrapping within each column, scrolling only the table if the
    // columns no longer fit at a readable width.
    egui::ScrollArea::horizontal().id_salt(("markdown-scroll", index)).show(ui, |ui| {
        Frame::new().stroke(border).corner_radius(4).inner_margin(Margin::symmetric(9, 6)).show(
            ui,
            |ui| {
                ui.set_min_width(total);
                let left = ui.cursor().left();
                let grid = egui::Grid::new(("markdown-table", index))
                    .min_col_width(width)
                    .max_col_width(width)
                    .spacing(gap)
                    .with_row_color(|row, style| match row {
                        0 => Some(style.visuals.extreme_bg_color),
                        n if n.is_multiple_of(2) => Some(style.visuals.faint_bg_color),
                        _ => None,
                    })
                    .show(ui, |ui| {
                        for (r, row) in rows.iter().enumerate() {
                            let color = if r == 0 {
                                ui.visuals().strong_text_color()
                            } else {
                                ui.visuals().text_color()
                            };
                            let style = TextFormat::simple(FontId::proportional(15.), color);
                            for cell in row {
                                let mut job = LayoutJob::default();
                                inline(&mut job, cell, &style, ui.visuals());
                                ui.add(egui::Label::new(job).wrap());
                            }
                            ui.end_row();
                            if r == 0 && rows.len() > 1 {
                                ui.painter().hline(
                                    left..=left + total,
                                    ui.cursor().top() - gap.y * 0.5,
                                    border,
                                );
                            }
                        }
                    });
                for col in 1..count {
                    let x = left + col as f32 * (width + gap.x) - gap.x * 0.5;
                    ui.painter().vline(x, grid.response.rect.y_range(), border);
                }
            },
        );
    });
}

// Never resolve an image, attachment, hyperlink or raw HTML as an external resource.
pub(crate) fn body(ui: &mut Ui, source: &str) {
    if source.len() > 128 * 1024 {
        ui.label("Preview supports up to 128 KiB.");
        return;
    }
    paint(ui, render(source, ui.visuals()));
}

fn paint<'a>(ui: &mut Ui, blocks: impl IntoIterator<Item = Block<'a>>) {
    for (i, block) in blocks.into_iter().enumerate() {
        match block {
            Block::Text(job) => paragraph(ui, job),
            Block::Code(code) => code_block(ui, code),
            Block::Table(rows) => table(ui, i, rows),
        }
    }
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
                        body(ui, &doc.buffer.text());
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
mod tests;
