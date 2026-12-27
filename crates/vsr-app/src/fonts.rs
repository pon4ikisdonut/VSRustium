//! System font discovery for crisp monospace code rendering with safe fallback.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Context, FontData, FontDefinitions, FontFamily};

/// Common monospace font candidate paths across Linux, macOS, and Windows.
const MONO_CANDIDATES: &[&str] = &[
    // Linux JetBrains Mono / Nerd Font variants
    "/usr/share/fonts/TTF/JetBrainsMonoNerdFontMono-Regular.ttf",
    "/usr/share/fonts/TTF/JetBrainsMonoNLNerdFontMono-Regular.ttf",
    "/usr/share/fonts/TTF/JetBrainsMonoNerdFont-Regular.ttf",
    "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
    "/usr/share/fonts/TTF/JetBrainsMono-Regular.ttf",
    // Fira Code / Cascadia / Hack
    "/usr/share/fonts/TTF/FiraCode-Regular.ttf",
    "/usr/share/fonts/truetype/firacode/FiraCode-Regular.ttf",
    "/usr/share/fonts/TTF/CascadiaCode.ttf",
    "/usr/share/fonts/TTF/Hack-Regular.ttf",
    // Widely installed reliable monospace fonts
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
    "/usr/share/fonts/liberation/LiberationMono-Regular.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    "/usr/share/fonts/TTF/LiberationMono-Regular.ttf",
    "/usr/share/fonts/droid/DroidSansMono.ttf",
    "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
    // macOS
    "/System/Library/Fonts/Menlo.ttc",
    "/Library/Fonts/SF-Mono-Regular.otf",
    // Windows
    "C:\\Windows\\Fonts\\CascadiaMono.ttf",
    "C:\\Windows\\Fonts\\consola.ttf",
];

/// Common clean UI sans-serif font candidate paths.
const UI_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/TTF/Inter-Regular.ttf",
    "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
    "C:\\Windows\\Fonts\\segoeui.ttf",
];

/// Result of attempting to load system fonts.
#[derive(Debug, Clone)]
pub struct LoadedFonts {
    pub mono_path: Option<PathBuf>,
    pub ui_path: Option<PathBuf>,
}

/// Finds the first readable monospace font on disk matching an optional preference.
pub fn find_monospace_font(preferred_family: Option<&str>) -> Option<PathBuf> {
    if let Some(pref) = preferred_family {
        let lower = pref.to_ascii_lowercase();
        for candidate in MONO_CANDIDATES {
            if candidate.to_ascii_lowercase().contains(&lower) && Path::new(candidate).is_file() {
                return Some(PathBuf::from(candidate));
            }
        }
    }
    MONO_CANDIDATES.iter().find(|p| Path::new(p).is_file()).map(PathBuf::from)
}

/// Finds the first readable UI sans-serif font on disk.
pub fn find_ui_font() -> Option<PathBuf> {
    UI_CANDIDATES.iter().find(|p| Path::new(p).is_file()).map(PathBuf::from)
}

static UI_BOLD: std::sync::LazyLock<FontFamily> =
    std::sync::LazyLock::new(|| FontFamily::Name("vsr_ui_bold".into()));

/// egui's strong style changes the foreground color. Use an actual bold
/// typeface for section headings where the system provides one.
pub fn ui_bold(ui: &egui::Ui, size: f32) -> egui::FontId {
    if ui.fonts(|f| f.families().contains(&*UI_BOLD)) {
        egui::FontId::new(size, UI_BOLD.clone())
    } else {
        egui::FontId::proportional(size)
    }
}

/// Configures `egui` fonts using discovered system fonts, falling back safely to defaults.
pub fn install_fonts(ctx: &Context, preferred_mono: Option<&str>) -> LoadedFonts {
    let mut defs = FontDefinitions::default();
    for (family, name, data) in [
        (
            crate::ui::icons::CODICON.clone(),
            "codicon",
            &include_bytes!("../assets/codicon.ttf")[..],
        ),
        (crate::ui::icons::SETI.clone(), "seti", &include_bytes!("../assets/seti.ttf")[..]),
    ] {
        defs.font_data.insert(name.to_owned(), Arc::new(FontData::from_static(data)));
        defs.families.insert(family, vec![name.to_owned()]);
    }
    let mono_path = find_monospace_font(preferred_mono);
    let ui_path = find_ui_font();

    if let Some(path) = &mono_path {
        if let Ok(bytes) = std::fs::read(path) {
            defs.font_data.insert("vsr_mono".to_owned(), Arc::new(FontData::from_owned(bytes)));
            if let Some(family) = defs.families.get_mut(&FontFamily::Monospace) {
                family.insert(0, "vsr_mono".to_owned());
            }
        }
    }

    if let Some(path) = &ui_path {
        if let Ok(bytes) = std::fs::read(path) {
            defs.font_data.insert("vsr_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
            if let Some(family) = defs.families.get_mut(&FontFamily::Proportional) {
                family.insert(0, "vsr_ui".to_owned());
            }
        }
    }

    if let Some(path) = &ui_path {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let bold = match name.as_ref() {
            "segoeui.ttf" => "segoeuib.ttf".to_owned(),
            "DejaVuSans.ttf" => "DejaVuSans-Bold.ttf".to_owned(),
            _ => name.replace("-Regular.", "-Bold."),
        };
        if bold != name {
            if let Ok(bytes) = std::fs::read(path.with_file_name(bold)) {
                let mut family = defs.families[&FontFamily::Proportional].clone();
                defs.font_data.insert("ui-bold".into(), Arc::new(FontData::from_owned(bytes)));
                family.insert(0, "ui-bold".into());
                defs.families.insert(UI_BOLD.clone(), family);
            }
        }
    }
    ctx.set_fonts(defs);
    LoadedFonts { mono_path, ui_path }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_monospace_does_not_panic_on_missing_preference() {
        let _ = find_monospace_font(Some("DefinitelyNonexistentFontFamilyXYZ"));
    }
}
