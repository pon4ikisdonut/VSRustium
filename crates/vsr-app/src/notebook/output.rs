//! The current cell owns its output. Only native text and decoded pixel buffers reach egui.
use super::{multiline, png::Budget, MAX_OUTPUT};
use egui::{ColorImage, TextureHandle};
use serde_json::Value;
use std::sync::{mpsc, Arc, Mutex};

const MAX_ENTRIES: usize = 256;

#[derive(Clone)]
enum Block<I> {
    Text(String),
    Image(I),
    Notice(&'static str),
}

type Decoded = Vec<Block<ColorImage>>;

fn entries(cell: &Value) -> &[Value] {
    cell.get("outputs").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn png(entry: &Value) -> Option<&Value> {
    match entry["output_type"].as_str()? {
        "display_data" | "execute_result" => entry["data"].get("image/png"),
        _ => None,
    }
}

fn decode(cell: &Value, side: usize) -> Decoded {
    let mut budget = Budget::new(side);
    let mut rows = Vec::new();
    let mut remaining = MAX_OUTPUT;
    let mut truncated = entries(cell).len() > MAX_ENTRIES;
    for entry in entries(cell).iter().take(MAX_ENTRIES) {
        let image = png(entry);
        if let Some(value) = image {
            match budget.decode(value) {
                Ok(image) => {
                    rows.push(Block::Image(image));
                    continue;
                }
                Err(reason) => rows.push(Block::Notice(reason)),
            }
        }
        if remaining == 0 {
            truncated = true;
            continue;
        }
        let text = entry
            .get("text")
            .or_else(|| entry["data"].get("text/plain"))
            .and_then(|v| multiline(v, ""))
            .or_else(|| entry.get("traceback").and_then(|v| multiline(v, "\n")));
        if image.is_some() && text.is_none() {
            continue;
        }
        let mut text = text.unwrap_or_else(|| "[No plain text output]".to_owned());
        text.push('\n');
        if text.len() > remaining {
            let mut end = remaining;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            remaining = 0;
            truncated = true;
        } else {
            remaining -= text.len();
        }
        if let Some(Block::Text(previous)) = rows.last_mut() {
            previous.push_str(&text);
        } else {
            // Avoid caching capacity from a very large truncated string.
            text.shrink_to_fit();
            rows.push(Block::Text(text));
        }
    }
    if truncated {
        rows.push(Block::Notice("[Output truncated]"));
    }
    rows
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    index: usize,
    run: Option<u64>,
    side: usize,
}

impl Key {
    fn cell(self, source: &Value) -> &Value {
        if self.run.is_some() {
            source
        } else {
            &source["cells"][self.index]
        }
    }
}

#[derive(Clone)]
struct Pending {
    key: Key,
    result: Arc<Mutex<mpsc::Receiver<Decoded>>>,
}

#[derive(Clone, Default)]
pub(super) struct Preview {
    key: Option<Key>,
    rows: Vec<Block<TextureHandle>>,
    pending: Option<Pending>,
}

impl Preview {
    pub(super) fn clear(&mut self) {
        self.key = None;
        self.rows.clear();
    }

    fn upload(&mut self, ctx: &egui::Context, key: Key, decoded: Decoded) {
        self.key = Some(key);
        self.rows = decoded
            .into_iter()
            .map(|block| match block {
                Block::Text(text) => Block::Text(text),
                Block::Notice(reason) => Block::Notice(reason),
                Block::Image(image) => Block::Image(ctx.load_texture(
                    "notebook-png",
                    image,
                    egui::TextureOptions::LINEAR,
                )),
            })
            .collect();
    }

    fn prepare(&mut self, ctx: &egui::Context, key: Key, source: &Arc<Value>) {
        // Release the previous cell's textures immediately. Keep at most one
        // decoder in flight even when rapidly cycling between notebook cells.
        self.clear();
        if let Some(pending) = &self.pending {
            let result = pending.result.lock().unwrap().try_recv();
            let matches = pending.key == key;
            if matches!(result, Err(mpsc::TryRecvError::Empty)) {
                return;
            }
            self.pending = None;
            if matches {
                let rows = result.unwrap_or_else(|_| vec![Block::Notice("PNG preview failed.")]);
                self.upload(ctx, key, rows);
                return;
            }
        }
        if !entries(key.cell(source)).iter().take(MAX_ENTRIES).any(|e| png(e).is_some()) {
            self.upload(ctx, key, decode(key.cell(source), key.side));
            return;
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let source = Arc::clone(source);
        let repaint = ctx.clone();
        let worker = std::thread::Builder::new().name("notebook-png".into()).spawn(move || {
            let _ = sender.send(decode(key.cell(&source), key.side));
            repaint.request_repaint();
        });
        if worker.is_ok() {
            self.pending = Some(Pending { key, result: Arc::new(Mutex::new(receiver)) });
        } else {
            self.upload(ctx, key, vec![Block::Notice("Cannot start PNG preview.")]);
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        book: &Arc<Value>,
        index: usize,
        reply: Option<&Arc<Value>>,
    ) {
        let key = Key {
            index,
            run: reply.and_then(|value| value["id"].as_u64()),
            side: ui.input(|input| input.max_texture_side),
        };
        if self.key != Some(key) {
            self.prepare(ui.ctx(), key, reply.unwrap_or(book));
        }
        if self.pending.is_some() {
            ui.spinner();
            ui.weak("Loading PNG output…");
            return;
        }
        if self.rows.is_empty() {
            return;
        }
        ui.separator();
        ui.strong(if reply.is_some() { "Execution output" } else { "Saved output" });
        for block in &self.rows {
            match block {
                Block::Text(text) => {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(text.trim_end_matches('\n')).monospace(),
                        )
                        .wrap(),
                    );
                }
                Block::Notice(message) => {
                    ui.weak(*message);
                }
                Block::Image(texture) => {
                    let original = texture.size_vec2();
                    let scale = (ui.available_width().max(1.) / original.x).min(1.);
                    let description =
                        format!("PNG · {} × {}", texture.size()[0], texture.size()[1]);
                    ui.add(
                        egui::Image::new((texture.id(), original * scale)).alt_text(&description),
                    )
                    .on_hover_text(description);
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) fn plain(cell: &Value) -> String {
    decode(cell, 2048)
        .into_iter()
        .filter_map(|block| match block {
            Block::Text(text) => Some(text),
            _ => None,
        })
        .collect()
}
