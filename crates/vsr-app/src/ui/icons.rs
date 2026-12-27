//! Built-in VS Code Codicons and Seti file icons. See assets/NOTICE.md.
use egui::{Align2, Color32, FontFamily, FontId, Painter, Pos2, Rect};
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

pub fn draw_sidebar_toggle_icon(p: &Painter, r: Rect, c: Color32, filled: bool) {
    codicon(p, r.center(), if filled { '\u{ebf3}' } else { '\u{ec02}' }, 16., c);
}

pub fn draw_panel_toggle_icon(p: &Painter, r: Rect, c: Color32, filled: bool) {
    codicon(p, r.center(), if filled { '\u{ebf2}' } else { '\u{ec01}' }, 16., c);
}

pub fn draw_chevron(p: &Painter, center: Pos2, size: f32, expanded: bool, color: Color32) {
    codicon(p, center, if expanded { '\u{eab4}' } else { '\u{eab6}' }, size, color);
}

pub fn draw_close_x(p: &Painter, center: Pos2, half: f32, color: Color32) {
    codicon(p, center, '\u{ea76}', 4.0 * half, color);
}

pub fn draw_folder_icon(p: &Painter, rect: Rect, open: bool, color: Color32) {
    codicon(p, rect.center(), if open { '\u{eaf7}' } else { '\u{ea83}' }, 16., color);
}

pub fn draw_file_badge(p: &Painter, rect: Rect, _label: &str, color: Color32) {
    codicon(p, rect.center(), '\u{ea7b}', 16., color);
}
pub fn draw_explorer_icon(p: &Painter, rect: Rect, color: Color32) {
    codicon(p, rect.center(), '\u{eaf0}', rect.size().min_elem(), color);
}

pub fn draw_search_icon(p: &Painter, rect: Rect, color: Color32) {
    codicon(p, rect.center(), '\u{ea6d}', rect.size().min_elem(), color);
}

pub fn draw_git_icon(p: &Painter, rect: Rect, color: Color32) {
    codicon(p, rect.center(), '\u{ea68}', rect.size().min_elem(), color);
}

pub fn draw_debug_icon(p: &Painter, rect: Rect, color: Color32) {
    codicon(p, rect.center(), '\u{eb91}', rect.size().min_elem(), color);
}

pub fn draw_extensions_icon(p: &Painter, rect: Rect, color: Color32) {
    codicon(p, rect.center(), '\u{eae6}', rect.size().min_elem(), color);
}

pub fn draw_gear_icon(p: &Painter, rect: Rect, color: Color32) {
    codicon(p, rect.center(), '\u{eb51}', rect.size().min_elem(), color);
}

pub fn draw_split_editor_icon(p: &Painter, rect: Rect, color: Color32) {
    codicon(p, rect.center(), '\u{eb56}', rect.size().min_elem(), color);
}

#[cfg(test)]
mod tests {
    use super::*;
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
