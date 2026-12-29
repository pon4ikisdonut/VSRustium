//! Built-in VS Code Codicons and Seti file icons. See assets/NOTICE.md.
use crate::theme::FileIconTheme;
use egui::{Align2, Color32, FontFamily, FontId, Painter, Pos2};
use std::path::Path;
use std::sync::LazyLock;

mod seti;

pub(crate) static CODICON: LazyLock<FontFamily> =
    LazyLock::new(|| FontFamily::Name("codicon".into()));
pub(crate) static SETI: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("seti".into()));

pub fn codicon_font(size: f32) -> FontId {
    FontId::new(size, CODICON.clone())
}

fn glyph(painter: &Painter, center: Pos2, glyph: char, font: FontId, color: Color32) {
    let mut buffer = [0; 4];
    painter.text(center, Align2::CENTER_CENTER, glyph.encode_utf8(&mut buffer), font, color);
}

pub fn codicon(painter: &Painter, center: Pos2, ch: char, size: f32, color: Color32) {
    glyph(painter, center, ch, codicon_font(size), color);
}

fn file_glyph(name: &str) -> Option<(char, u32, u32)> {
    // Exact names (e.g. README.md) win over compound and simple suffixes.
    let lower;
    let mut name = if name.bytes().any(|b| b.is_ascii_uppercase()) {
        lower = name.to_ascii_lowercase();
        lower.as_str()
    } else {
        name
    };
    if let Some(icon) = seti::named(name) {
        return Some(icon);
    }
    while let Some((_, suffix)) = name.split_once('.') {
        if let Some(icon) = seti::extension(suffix) {
            return Some(icon);
        }
        name = suffix;
    }
    None
}

fn minimal_glyph(path: &Path) -> char {
    use vsr_core::LanguageId;
    match LanguageId::from_path(path) {
        LanguageId::Markdown => '\u{eb1d}',
        LanguageId::PlainText => {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
            match ext.to_ascii_lowercase().as_str() {
                "svg" | "png" | "jpg" | "jpeg" | "webp" | "gif" | "ico" | "mp3" | "mp4" => {
                    '\u{eaea}'
                }
                "zip" | "tar" | "gz" | "7z" | "xz" => '\u{eaef}',
                "pdf" => '\u{eaeb}',
                "txt" | "log" => '\u{ec5e}',
                _ => '\u{ea7b}',
            }
        }
        _ => '\u{eae9}',
    }
}

impl FileIconTheme {
    pub(crate) fn paint(
        self,
        painter: &Painter,
        center: Pos2,
        path: &Path,
        size: f32,
        color: Color32,
    ) {
        match self {
            Self::Seti => file_icon(painter, center, path, size, color),
            Self::Minimal => codicon(painter, center, minimal_glyph(path), size, color),
            Self::Hidden => {}
        }
    }
}

pub fn file_icon(painter: &Painter, center: Pos2, path: &Path, size: f32, color: Color32) {
    let icon = path.file_name().and_then(|n| n.to_str()).and_then(file_glyph);
    let (ch, fg) = if let Some((ch, dark, light)) = icon {
        let rgb = if painter.ctx().style().visuals.dark_mode { dark } else { light };
        (ch, Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8))
    } else {
        ('\u{e023}', color)
    };
    glyph(painter, center, ch, FontId::new(size * 1.5, SETI.clone()), fg);
}

pub fn draw_chevron(p: &Painter, center: Pos2, size: f32, expanded: bool, color: Color32) {
    codicon(p, center, if expanded { '\u{eab4}' } else { '\u{eab6}' }, size, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_icon_theme_minimal_uses_embedded_codicons_and_hidden_paints_nothing() {
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let files = ["例.RS", "README.md", "art.SVG", "a.tar.gz", "doc.PDF", "app.log", "unknown"];
        let fg = Color32::from_rgb(12, 34, 56);
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            for (index, name) in files.iter().enumerate() {
                let path = Path::new(name);
                let center = egui::pos2(16. + index as f32 * 24., 16.);
                FileIconTheme::Minimal.paint(&painter, center, path, 16., fg);
                FileIconTheme::Hidden.paint(&painter, center, path, 16., fg);
            }
            ctx.fonts(|fonts| {
                for file in files {
                    assert!(fonts.has_glyph(&codicon_font(16.), minimal_glyph(Path::new(file))));
                }
            });
        });
        let mut glyphs = std::collections::BTreeSet::new();
        for shape in output.shapes {
            if let egui::Shape::Text(text) = shape.shape {
                let format = &text.galley.job.sections[0].format;
                assert_eq!(format.font_id.family, CODICON.clone());
                let color =
                    text.override_text_color.unwrap_or(if format.color == Color32::PLACEHOLDER {
                        text.fallback_color
                    } else {
                        format.color
                    });
                assert_eq!(color, fg);
                assert!(glyphs.insert(text.galley.text().to_owned()));
            }
        }
        assert_eq!(glyphs.len(), files.len());
    }

    #[test]
    fn exact_names_take_precedence_and_icon_fonts_contain_their_glyphs() {
        assert_eq!(file_glyph("README.md"), seti::named("readme.md"));
        assert_ne!(file_glyph("readme.md"), file_glyph("guide.md"));
        assert_eq!(file_glyph("例.RS"), file_glyph("main.rs"));
        assert!(file_glyph("file.unknown-suffix").is_none());
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            ctx.fonts(|fonts| {
                let seti = FontId::new(24.0, SETI.clone());
                for file in ["main.rs", "Cargo.toml", "README.md", ".gitignore", "app.tsx"] {
                    assert!(fonts.has_glyph(&seti, file_glyph(file).expect("known file type").0));
                }
                assert!(fonts.has_glyph(&codicon_font(24.0), '\u{eaf0}'));
            });
        });
    }
}
